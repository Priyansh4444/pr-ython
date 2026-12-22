#![cfg_attr(all(target_os = "linux", not(test)), no_main)]

mod alloc;
mod py;
mod replay;
mod warm;

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use replay::Consumed;

// Linux x86-64 supplies a 16-byte aligned process stack. Preserve the stack
// and the loader finalizer in rdx for glibc if the probe declines the command.
#[cfg(scalar_entry)]
core::arch::global_asm!(
    ".pushsection .text.pry_entry,\"ax\",@progbits",
    ".global pry_entry",
    ".hidden pry_probe",
    ".type pry_entry,@function",
    "pry_entry:",
    "cmp qword ptr [rsp], 3",
    "jne _start",
    // Leave files and other CLI modes on the original entry page. Read
    // one byte at a time so even empty arguments are safe at page boundaries.
    "mov rax, [rsp + 16]",
    "cmp byte ptr [rax], 45", // '-'
    "jne _start",
    "cmp byte ptr [rax + 1], 99", // 'c'
    "jne _start",
    "cmp byte ptr [rax + 2], 0",
    "jne _start",
    "mov rdi, rsp",
    "push rdx",
    "sub rsp, 8",
    "call pry_probe",
    "add rsp, 8",
    "pop rdx",
    "jmp _start",
    ".size pry_entry, .-pry_entry",
    ".popsection",
);

#[global_allocator]
static ALLOCATOR: alloc::Allocator = alloc::Allocator;

/// Largest script or stdin program the native runtime accepts.
const SOURCE_LIMIT: u64 = 8 << 20;

struct Invocation {
    source: Source,
    argv: Vec<String>,
    optimize: bool,
}

enum Source {
    Command(String),
    File(PathBuf),
    Stdin,
}

#[cfg(not(all(target_os = "linux", not(test))))]
fn main() -> std::process::ExitCode {
    alloc::Allocator::serve_this_thread();
    launch(env::args_os(), true).into()
}

/// The C entry point, in place of the Rust runtime's. That one also installs a handler for
/// overflows of the main stack, for which it reads `/proc/self/maps`; programs run on a guarded
/// stack of their own, so it would be a third of the system calls of a launch for nothing.
#[cfg(all(target_os = "linux", not(test)))]
#[unsafe(no_mangle)]
extern "C" fn main(count: libc::c_int, arguments: *const *const libc::c_char) -> libc::c_int {
    alloc::Allocator::serve_this_thread();
    let intact = prepare_process();
    let arguments = (0..usize::try_from(count).unwrap_or(0)).map(|index| {
        // SAFETY: the C library passes `count` pointers to strings that live as long as the process.
        let argument = unsafe { std::ffi::CStr::from_ptr(*arguments.add(index)) };
        OsStr::from_bytes(argument.to_bytes()).to_owned()
    });
    let status = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| launch(arguments, intact))).unwrap_or(101);
    let _ = io::stdout().flush();
    status.into()
}

/// What the Rust runtime does that matters here: it ignores SIGPIPE, so that writing to a
/// closed pipe is an error, and opens closed standard descriptors, so that no file takes their
/// number. These close again when `CPython` takes over. False if there were any.
#[cfg(all(target_os = "linux", not(test)))]
fn prepare_process() -> bool {
    let mut intact = true;
    let mut standard = [0, 1, 2].map(|fd| libc::pollfd { fd, events: 0, revents: 0 });
    // SAFETY: plain system calls, on live buffers and constant strings, before any thread starts.
    unsafe {
        if libc::poll(standard.as_mut_ptr(), 3, 0) > 0 {
            for closed in standard.iter().filter(|entry| entry.revents & libc::POLLNVAL != 0) {
                debug_assert!(closed.fd <= 2);
                intact = false;
                libc::open(c"/dev/null".as_ptr(), libc::O_RDWR | libc::O_CLOEXEC);
            }
        }
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    intact
}

/// Runs a command line. Without `intact` standard streams the program goes to `CPython`, where
/// `sys.stdin` and the like are then `None`.
fn launch(mut invocation: impl Iterator<Item = OsString>, intact: bool) -> u8 {
    let launcher = PathBuf::from(invocation.next().unwrap_or_default());
    let invocation: Vec<_> = invocation.collect();
    if launcher.file_name().and_then(OsStr::to_str) == Some("uv") {
        return launch_uv(&launcher, &invocation, intact);
    }
    let (alias, args) = match invocation.as_slice() {
        [flag, name, rest @ ..] if flag == "--as" => match name.to_str() {
            Some("python") => (Some("python"), rest),
            Some("python3") => (Some("python3"), rest),
            _ => {
                eprintln!("error[PRY007]: expected --as python or --as python3");
                return 2;
            }
        },
        args => (None, args),
    };
    let interpreter = Interpreter { launcher: &launcher, alias };
    match args {
        [flag] if flag == "--cpython-path" => return print_cpython_path(&interpreter),
        [flag, paths @ ..] if flag == "--check" => return check_files(&interpreter, paths),
        [flag, rest @ ..] if flag == "--native" => return run_native_strict(&interpreter, rest),
        [flag, rest @ ..] if flag == "--warm" => return warm::command(rest),
        _ => {}
    }
    // Program text read from stdin, which CPython must receive again on hand-off.
    let mut consumed = None;
    let mut packages = None;
    if let Some(invocation) = parse_invocation(args, false)
        && intact
        && native_environment()
        && let Ok(request) = invocation.load(false, &mut consumed)
    {
        // Few scripts without an import need CPython, and those would gain little. Bound the
        // negative check so large scripts still take the normal switch probe.
        // A warm CPython started with its own settings, so it takes no PYTHON variable.
        if (request.source.len() > 4096 || memchr::memmem::find(request.source.as_bytes(), b"import ").is_some())
            && warm::enabled()
            && !env::vars_os().any(|(name, _)| name.as_bytes().starts_with(b"PYTHON"))
        {
            packages = warm::packages(&request.source);
        }
        let search = py::imports::script_directory(&request.mode);
        if let Some(module) = py::leading_external_import(&request.source)
            && !search.is_some_and(|directory| py::imports::is_local(&directory, module))
        {
            if env::var_os("PR_YTHON_EXPLAIN").is_some() {
                eprintln!("  note: pr-ython native runtime declined: module {module} is not provided natively");
            }
        } else {
            let selected = reference(&interpreter);
            if !matches!(selected, Some((_, true))) {
                match py::run(py::Request { cpython: selected.map(|(path, _)| path), ..request }) {
                    py::Outcome::Exit(code) => return exit_status(code),
                    py::Outcome::Fallback(reason) => {
                        if env::var_os("PR_YTHON_EXPLAIN").is_some() {
                            eprintln!("  note: pr-ython native runtime declined: {reason}");
                        }
                    }
                }
            }
        }
    }
    if let Some(stdin) = consumed
        && let Err(error) = stdin.replay()
    {
        return cannot_start(&error);
    }
    if let Some(packages) = packages
        && let Some((path, false)) = reference(&interpreter)
        && let Some(code) = warm::run(&path, args, &packages)
    {
        return code;
    }
    cannot_start(&exec_python(&interpreter, args))
}

fn uv_disables_native(name: &[u8]) -> bool {
    disables_native(name)
        || matches!(
            name,
            b"UV_PROJECT"
                | b"UV_PROJECT_ENVIRONMENT"
                | b"UV_PYTHON"
                | b"UV_PYTHON_PREFERENCE"
                | b"UV_MANAGED_PYTHON"
                | b"UV_NO_MANAGED_PYTHON"
                | b"UV_SYSTEM_PYTHON"
                | b"UV_VENV_CLEAR"
                | b"UV_OFFLINE"
                | b"UV_FROZEN"
                | b"UV_LOCKED"
                | b"UV_NO_CONFIG"
                | b"UV_CONFIG_FILE"
                | b"UV_INDEX"
                | b"UV_INDEX_URL"
                | b"UV_EXTRA_INDEX_URL"
                | b"UV_FIND_LINKS"
                | b"UV_ACTIVE"
        )
}

fn has_uv_user_config() -> bool {
    if Path::new("/etc/uv/uv.toml").is_file() {
        return true;
    }
    let config_root = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| PathBuf::from(h).join(".config")));
    config_root.is_some_and(|root| root.join("uv").join("uv.toml").is_file())
}

fn uv_env_allows_native() -> bool {
    !has_uv_user_config() && !env::vars_os().any(|(name, _)| uv_disables_native(name.as_bytes()))
}

fn has_uv_project_ancestor(start: &Path) -> bool {
    let mut dir = start.to_path_buf();
    loop {
        if dir.join("pyproject.toml").is_file()
            || dir.join("uv.lock").is_file()
            || dir.join(".venv").is_dir()
            || dir.join("uv.toml").is_file()
            || dir.join(".uv").is_dir()
        {
            return true;
        }
        if !dir.pop() {
            return false;
        }
    }
}

fn in_uv_project_dir(script: Option<&Path>) -> bool {
    let Ok(cwd) = env::current_dir() else {
        return true;
    };
    if has_uv_project_ancestor(&cwd) {
        return true;
    }
    if let Some(script) = script {
        let abs = if script.is_absolute() { script.to_path_buf() } else { cwd.join(script) };
        if let Some(parent) = abs.parent()
            && has_uv_project_ancestor(parent)
        {
            return true;
        }
        if let Ok(canon) = fs::canonicalize(&abs)
            && let Some(parent) = canon.parent()
            && has_uv_project_ancestor(parent)
        {
            return true;
        }
    }
    false
}

/// Parses strictly `uv run [--no-project] [--] (python|python3|<script.py>) [ARGS...]`,
/// declining any other subcommand, flag, or project/dependency option to the real `uv`.
fn parse_uv_run(args: &[OsString]) -> Option<(&'static str, Vec<OsString>)> {
    let rest = args.strip_prefix(&[OsString::from("run")])?;
    let (no_project, rest) = match rest {
        [flag, tail @ ..] if flag == "--no-project" => (true, tail),
        _ => (false, rest),
    };
    let rest = match rest {
        [sep, tail @ ..] if sep == "--" => tail,
        _ => rest,
    };
    let (first, tail) = rest.split_first()?;
    let cmd = first.to_str()?;
    let script_path = (!cmd.starts_with('-')
        && !matches!(cmd, "python" | "python3")
        && Path::new(cmd).extension().and_then(OsStr::to_str) == Some("py"))
    .then(|| Path::new(cmd));
    if !no_project && in_uv_project_dir(script_path) {
        return None;
    }
    match cmd {
        "python" => Some(("python", tail.to_vec())),
        "python3" => Some(("python3", tail.to_vec())),
        _ if script_path.is_some() => Some(("python3", rest.to_vec())),
        _ => None,
    }
}

fn exec_named(launcher: &Path, name: &str, args: &[OsString]) -> io::Error {
    let own_file = match env::current_exe().and_then(fs::metadata) {
        Ok(file) => file,
        Err(error) => return error,
    };
    let path = env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    let cwd = env::current_dir().ok();
    let absolute = |p: &Path| if p.is_absolute() { Some(p.to_path_buf()) } else { Some(cwd.as_ref()?.join(p)) };
    let mut candidates = Vec::new();
    let mut seen = std::collections::HashSet::<_, foldhash::fast::FixedState>::default();
    for dir in env::split_paths(&path) {
        if let Some(dir) = absolute(&dir) {
            let candidate = dir.join(name);
            if seen.insert(candidate.as_os_str().to_owned()) {
                candidates.push(candidate);
            }
        }
    }
    if let Some(abs_launcher) = absolute(launcher)
        && let Some(index) = candidates.iter().position(|c| *c == abs_launcher)
    {
        candidates.drain(..=index);
    }
    let mut failure = io::Error::new(io::ErrorKind::NotFound, format!("no {name} executable on PATH"));
    for candidate in candidates {
        let Ok(file) = fs::metadata(&candidate) else { continue };
        if !is_other_executable(&own_file, &file) {
            continue;
        }
        let error = Command::new(candidate).args(args).exec();
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {}
            io::ErrorKind::PermissionDenied => failure = error,
            _ => return error,
        }
    }
    failure
}

fn cannot_start_uv(error: &io::Error) -> u8 {
    eprintln!("error[PRY008]: pr-ython could not start uv: {error}");
    if error.kind() == io::ErrorKind::NotFound { 127 } else { 126 }
}

/// Drop-in `uv` launcher: runs standalone `uv run [--no-project] (python|python3|script.py)`
/// natively via pr-ython and forwards every other command (or any fallback) straight to `uv`.
fn launch_uv(launcher: &Path, args: &[OsString], intact: bool) -> u8 {
    let mut consumed = None;
    if intact
        && uv_env_allows_native()
        && let Some((alias, py_args)) = parse_uv_run(args)
        && let Some(invocation) = parse_invocation(&py_args, false)
        && let Ok(request) = invocation.load(false, &mut consumed)
        && !request.source.contains("# /// script")
    {
        let interpreter = Interpreter { launcher, alias: Some(alias) };
        let search = py::imports::script_directory(&request.mode);
        let external = py::leading_external_import(&request.source)
            .is_some_and(|module| !search.is_some_and(|dir| py::imports::is_local(&dir, module)));
        if !external {
            let selected = reference(&interpreter);
            if !matches!(selected, Some((_, true)))
                && let py::Outcome::Exit(code) = py::run(py::Request { cpython: selected.map(|(p, _)| p), ..request })
            {
                return exit_status(code);
            }
        }
    }
    if let Some(stdin) = consumed
        && let Err(error) = stdin.replay()
    {
        return cannot_start_uv(&error);
    }
    cannot_start_uv(&exec_named(launcher, "uv", args))
}

fn cannot_start(error: &io::Error) -> u8 {
    eprintln!("error[PRY001]: pr-ython could not start CPython: {error}");
    eprintln!("  help: put CPython on PATH or set PR_YTHON_CPYTHON to its absolute path");
    if error.kind() == io::ErrorKind::NotFound { 127 } else { 126 }
}

const fn exit_status(code: i32) -> u8 {
    let [status, ..] = code.to_le_bytes();
    status
}

/// Parse the `CPython` command line forms the native runtime handles.
fn parse_invocation(args: &[OsString], strict: bool) -> Option<Invocation> {
    let (optimize, args) = match args {
        [flag, rest @ ..] if strict && flag == "-O" => (true, rest),
        _ => (false, args),
    };
    let (first, rest) = match args {
        [arg, rest @ ..] => (Some(arg.to_str()?), rest),
        [] => (None, args),
    };
    let (source, program, rest) = match (first, rest) {
        (Some("-c"), [code, rest @ ..]) => (Source::Command(code.to_str()?.to_owned()), "-c", rest),
        (Some("-"), _) if !io::IsTerminal::is_terminal(&io::stdin()) => (Source::Stdin, "-", rest),
        (None, _) if !io::IsTerminal::is_terminal(&io::stdin()) => (Source::Stdin, "", rest),
        (Some(path), _) if !path.starts_with('-') => (Source::File(PathBuf::from(path)), path, rest),
        _ => return None,
    };
    let mut arguments = Vec::with_capacity(rest.len().saturating_add(1));
    arguments.push(program.to_owned());
    for arg in rest {
        arguments.push(arg.to_str()?.to_owned());
    }
    Some(Invocation { source, argv: arguments, optimize })
}

impl Invocation {
    /// Reads the program. A program read from stdin is kept in `consumed`, even when it is not
    /// usable, so a hand-off can give `CPython` the same input.
    fn load(self, strict: bool, consumed: &mut Option<Consumed>) -> io::Result<py::Request> {
        let (mode, source) = match self.source {
            Source::Command(code) => (py::Mode::Command, code),
            Source::File(path) => {
                let source = read_source(&path)?;
                (py::Mode::File(path), source)
            }
            Source::Stdin => {
                let Some(read) = Consumed::read() else {
                    return Err(io::Error::new(io::ErrorKind::InvalidInput, "stdin is not a pipe or a regular file"));
                };
                let stdin = consumed.insert(read);
                if let Some(error) = stdin.error.take() {
                    return Err(error);
                }
                let source = std::str::from_utf8(&stdin.bytes).map_err(io::Error::other)?.to_owned();
                (py::Mode::Stdin, source)
            }
        };
        if u64::try_from(source.len()).unwrap_or(u64::MAX) > SOURCE_LIMIT
            || source.contains('\0')
            || declares_other_encoding(&source)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "expected bounded UTF-8 Python source"));
        }
        Ok(py::Request {
            mode,
            source,
            argv: self.argv,
            optimize: self.optimize,
            check_only: false,
            strict,
            cpython: None,
        })
    }
}

/// The text of a Python file pr-ython can run.
fn read_source(path: &Path) -> io::Result<String> {
    let source = read_regular_text(path, SOURCE_LIMIT)?;
    if source.contains('\0') || declares_other_encoding(&source) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected bounded UTF-8 Python source"));
    }
    Ok(source)
}

/// Whether one of the first two lines declares an encoding other than UTF-8, as PEP 263
/// reads it: a comment matching `coding[:=]\s*([-\w.]+)`.
fn declares_other_encoding(source: &str) -> bool {
    source.lines().take(2).any(|line| {
        let Some(comment) = line.trim_start_matches([' ', '\t', '\x0c']).strip_prefix('#') else { return false };
        comment.match_indices("coding").any(|(at, word)| {
            let after = comment.get(at.saturating_add(word.len())..).unwrap_or_default();
            let Some(name) = after.strip_prefix([':', '=']) else { return false };
            let name = name.trim_start_matches([' ', '\t']);
            let end = name.find(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))).unwrap_or(name.len());
            let name = name.get(..end).unwrap_or_default().to_ascii_lowercase().replace('_', "-");
            !matches!(name.as_str(), "utf-8" | "utf8")
        })
    })
}

fn run_native_strict(interpreter: &Interpreter<'_>, args: &[OsString]) -> u8 {
    let Some(invocation) = parse_invocation(args, true) else {
        eprintln!("error[PRY006]: expected --native SCRIPT [ARG ...], --native -c CODE, or --native -");
        return 2;
    };
    let request = match invocation.load(true, &mut None) {
        Ok(request) => py::Request { cpython: reference(interpreter).map(|(path, _)| path), ..request },
        Err(error) => {
            eprintln!("error[PRY006]: could not load the program: {error}");
            return 1;
        }
    };
    match py::run(request) {
        py::Outcome::Exit(code) => exit_status(code),
        py::Outcome::Fallback(reason) => {
            eprintln!("error[PRY006]: not runnable natively: {reason}");
            eprintln!("  help: run pr-ython --cpython-path to locate the reference interpreter");
            1
        }
    }
}

/// Parse and statically check scripts without executing them.
fn check_files(interpreter: &Interpreter<'_>, paths: &[OsString]) -> u8 {
    let cpython = reference(interpreter).map(|(path, _)| path);
    let mut native = 0usize;
    for path in paths {
        let path = Path::new(path);
        let verdict = match read_regular_text(path, SOURCE_LIMIT) {
            Err(error) => format!("fallback\tunreadable: {error}"),
            Ok(source) => {
                let request = py::Request {
                    mode: py::Mode::File(path.to_path_buf()),
                    source,
                    argv: vec![path.to_string_lossy().into_owned()],
                    optimize: false,
                    check_only: true,
                    strict: false,
                    cpython: cpython.clone(),
                };
                match py::run(request) {
                    py::Outcome::Exit(_) => {
                        native = native.saturating_add(1);
                        "candidate".to_string()
                    }
                    py::Outcome::Fallback(reason) => format!("fallback\t{reason}"),
                }
            }
        };
        println!("{}\t{verdict}", path.display());
    }
    eprintln!("{native}/{} passed static checks", paths.len());
    0
}

fn disables_native(name: &[u8]) -> bool {
    // A native run writes no bytecode and can write output unbuffered, and a fallback to
    // CPython passes either variable on.
    (name.starts_with(b"PYTHON") && !matches!(name, b"PYTHONDONTWRITEBYTECODE" | b"PYTHONUNBUFFERED"))
        || matches!(
            name,
            b"PR_YTHON_DISABLE" | b"PR_YTHON_CPYTHON" | b"FASTPYTHON_DISABLE" | b"VIRTUAL_ENV" | b"CONDA_PREFIX"
        )
}

#[cfg(not(target_os = "linux"))]
fn native_environment() -> bool {
    cfg!(target_os = "macos") && !env::vars_os().any(|(name, _)| disables_native(name.as_bytes()))
}

#[cfg(target_os = "linux")]
fn native_environment() -> bool {
    unsafe extern "C" {
        static mut environ: *const *const libc::c_char;
    }
    // SAFETY: only called from main at single-threaded startup, before any
    // environment mutation. Linux provides a null-terminated vector of C
    // strings. No borrow escapes this scan or survives an environment change.
    unsafe {
        let mut next = environ;
        if !next.is_null() {
            while !(*next).is_null() {
                let entry = std::ffi::CStr::from_ptr(*next).to_bytes();
                if let Some(end) = memchr::memchr(b'=', entry)
                    && let Some(name) = entry.get(..end)
                    && disables_native(name)
                {
                    return false;
                }
                next = next.add(1);
            }
        }
    }
    true
}

fn read_regular_text(path: &Path, limit: u64) -> io::Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a regular script"));
    }
    let file = fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("expected a regular file of at most {limit} bytes"),
        ));
    }
    let mut source = String::new();
    file.take(limit.saturating_add(1)).read_to_string(&mut source)?;
    if u64::try_from(source.len()).unwrap_or(u64::MAX) > limit {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("file exceeds {limit} bytes")));
    }
    Ok(source)
}

fn cpython_paths(interpreter: &Interpreter<'_>, own_file: &Metadata) -> io::Result<Vec<PathBuf>> {
    if let Some(configured) = env::var_os("PR_YTHON_CPYTHON").map(PathBuf::from) {
        if !configured.is_absolute() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "PR_YTHON_CPYTHON must be an absolute path"));
        }
        let file = fs::metadata(&configured)?;
        if !file.is_file() || same_file(own_file, &file) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "PR_YTHON_CPYTHON must point to a separate interpreter executable",
            ));
        }
        return Ok(vec![configured]);
    }

    let path = env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    let cwd = env::current_dir().ok();
    let absolute = |path: &Path| {
        if path.is_absolute() { Some(path.to_path_buf()) } else { Some(cwd.as_ref()?.join(path)) }
    };
    let mut paths = Vec::new();
    // Duplicates compare as bytes: comparing paths component by component made this scan a
    // visible share of startup, and a duplicate spelled differently is only a second stat.
    let mut seen = std::collections::HashSet::<_, foldhash::fast::FixedState>::default();
    for name in interpreter.names() {
        for directory in env::split_paths(&path) {
            if let Some(directory) = absolute(&directory) {
                let candidate = directory.join(name);
                if seen.insert(candidate.as_os_str().to_owned()) {
                    paths.push(candidate);
                }
            }
        }
    }
    // exec supplies the selected path as argv[0]. A copied shim must continue
    // down PATH from there so it cannot re-enter an earlier shim.
    if let Some(launcher) = absolute(interpreter.launcher)
        && let Some(index) = paths.iter().position(|candidate| *candidate == launcher)
    {
        paths.drain(..=index);
    }
    Ok(paths)
}

fn same_file(left: &Metadata, right: &Metadata) -> bool {
    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

struct Interpreter<'a> {
    launcher: &'a Path,
    alias: Option<&'static str>,
}

impl Interpreter<'_> {
    fn names(&self) -> &'static [&'static str] {
        match self.alias.or_else(|| self.launcher.file_name().and_then(OsStr::to_str)) {
            Some("python") => &["python"],
            Some("python3") => &["python3"],
            _ => &["python", "python3"],
        }
    }
}

fn is_other_executable(own_file: &Metadata, candidate: &Metadata) -> bool {
    candidate.is_file() && candidate.permissions().mode() & 0o111 != 0 && !same_file(own_file, candidate)
}

/// Most commands only need the first executable. The launcher itself cannot
/// hide an earlier candidate if its name differs or it is first on PATH.
/// For copied shims later on PATH, use the full resolver's forward-only rule.
fn reference_path(interpreter: &Interpreter<'_>, own_file: &Metadata) -> Option<PathBuf> {
    let executable = |path: &Path| fs::metadata(path).is_ok_and(|file| is_other_executable(own_file, &file));
    let full = || cpython_paths(interpreter, own_file).ok()?.into_iter().find(|path| executable(path));
    if !interpreter.launcher.is_absolute() || env::var_os("PR_YTHON_CPYTHON").is_some() {
        return full();
    }
    let path = env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin:/bin"));
    let mut candidate = PathBuf::new();
    for &name in interpreter.names() {
        let mut seen = smallvec::SmallVec::<[&[u8]; 16]>::new();
        for raw in path.as_bytes().split(|&byte| byte == b':') {
            if !raw.starts_with(b"/") || seen.len() == seen.inline_size() {
                return full();
            }
            // Path::join adds one slash if needed. Compare its byte spelling,
            // including non-UTF-8 names, without allocating the joined path.
            let key = raw.strip_suffix(b"/").unwrap_or(raw);
            if seen.contains(&key) {
                continue;
            }
            candidate.clear();
            candidate.push(OsStr::from_bytes(raw));
            candidate.push(name);
            seen.push(key);
            if seen.len() == 1 && interpreter.launcher.file_name() == Some(OsStr::new(name)) {
                if candidate != interpreter.launcher {
                    return full();
                }
                continue;
            }
            if executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// The `CPython` a hand-off would run, and whether it belongs to a virtual environment.
fn reference(interpreter: &Interpreter<'_>) -> Option<(PathBuf, bool)> {
    let own_file = env::current_exe().and_then(fs::metadata).ok()?;
    let path = reference_path(interpreter, &own_file)?;
    let venv = path
        .parent()
        .is_some_and(|directory| directory.join("pyvenv.cfg").is_file() || directory.join("../pyvenv.cfg").is_file());
    Some((path, venv))
}

fn print_cpython_path(selection: &Interpreter<'_>) -> u8 {
    let result = (|| {
        let own_path = env::current_exe()?;
        let own_file = fs::metadata(&own_path)?;
        let mut own_contents = None;
        let interpreter = cpython_paths(selection, &own_file)?
            .into_iter()
            .find(|path| {
                let Ok(file) = fs::metadata(path) else {
                    return false;
                };
                if !is_other_executable(&own_file, &file) {
                    return false;
                }
                if file.len() == own_file.len() {
                    let contents = own_contents.get_or_insert_with(|| fs::read(&own_path).ok());
                    if contents.as_ref().is_some_and(|own| fs::read(path).is_ok_and(|other| other == *own)) {
                        return false;
                    }
                }
                true
            })
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no executable python on PATH"))?;
        let mut stdout = io::stdout().lock();
        stdout.write_all(interpreter.as_os_str().as_bytes())?;
        stdout.write_all(b"\n")
    })();
    match result {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("error[PRY002]: pr-ython could not report a CPython path: {error}");
            1
        }
    }
}

fn exec_python(selection: &Interpreter<'_>, args: &[OsString]) -> io::Error {
    let lookup = env::current_exe()
        .and_then(fs::metadata)
        .and_then(|own_file| cpython_paths(selection, &own_file).map(|paths| (own_file, paths)));
    let (own_file, candidates) = match lookup {
        Ok(search) => search,
        Err(error) => return error,
    };
    let explain = env::var_os("PR_YTHON_EXPLAIN").is_some();
    let mut failure = io::Error::new(io::ErrorKind::NotFound, "no Python executable on PATH");
    for interpreter in candidates {
        let file = match fs::metadata(&interpreter) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                failure = error;
                continue;
            }
            Err(_) => continue,
        };
        if !file.is_file() || same_file(&own_file, &file) {
            continue;
        }
        if explain {
            describe_handoff(&interpreter);
        }
        let error = Command::new(interpreter).args(args).exec();
        match error.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory => {}
            io::ErrorKind::PermissionDenied => failure = error,
            _ => return error,
        }
    }
    failure
}

fn describe_handoff(interpreter: &Path) {
    let quoted_path = std::fmt::from_fn(|formatter| std::fmt::Debug::fmt(interpreter, formatter));
    eprintln!("  note: pr-ython is handing off to {quoted_path}");
    eprintln!("  help: to bypass pr-ython, invoke that executable with the original arguments and input");
}

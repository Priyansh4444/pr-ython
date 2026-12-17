//! Native runtime for a Python subset. Anything outside the subset falls back to `CPython`
//! before the first externally visible side effect.

/// Records an operation for type feedback when built with `--features feedback`.
macro_rules! feedback {
    ($($arg:tt)*) => {
        #[cfg(feature = "feedback")]
        super::feedback::record(format_args!($($arg)*));
    };
}

/// The shape of a value, for `feedback!` (which drops its arguments in other builds).
#[cfg(feature = "feedback")]
macro_rules! shape {
    ($value:expr) => {
        super::feedback::shape($value)
    };
}

mod archive;
mod ast;
mod attrs;
mod bigint;
mod bisect;
mod builtins;
mod classes;
mod counter;
mod csv;
mod datetime;
mod deque;
mod difflib;
#[cfg(feature = "feedback")]
mod feedback;
mod format;
mod fs;
mod generator;
mod heapq;
mod html;
mod interp;
mod json;
mod lexer;
mod library;
mod modules;
mod native;
mod norm;
mod objects;
mod parser;
mod printable;
mod process;
mod random;
mod re;
mod resolve;
mod shared;
mod strindex;
mod strings;
mod structs;
mod syntax;
mod tempfile;
mod timefmt;
mod toml;
mod traceback;
mod urls;
mod value;

use interp::{Ex, Interp};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use value::{ExcKind, ExcObj, Value};

pub enum Mode {
    /// Script path as given on the command line.
    File(PathBuf),
    Command,
    Stdin,
}

pub struct Request {
    pub mode: Mode,
    pub source: String,
    /// sys.argv as `CPython` would build it.
    pub argv: Vec<String>,
    pub optimize: bool,
    /// Parse and statically check only; never execute.
    pub check_only: bool,
    pub strict: bool,
    /// The interpreter that runs whatever pr-ython hands off.
    pub cpython: Option<PathBuf>,
}

pub enum Outcome {
    Exit(i32),
    Fallback(String),
}

/// Whether scripts can import the module `name` without `CPython`.
pub fn is_native_module(name: &str) -> bool {
    modules::module_static(name).is_some()
}

/// A leading import of an external package can go straight to `CPython`.
/// Continue across only complete, unaliased import lines so the scan cannot
/// enter a multiline expression or string.
pub fn leading_external_import(source: &str) -> Option<&str> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    for line in source.lines().take(16) {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let space = [' ', '\t', '\u{c}'];
        let (keyword, rest) = line.split_once(space)?;
        if !matches!(keyword, "import" | "from") {
            return None;
        }
        let rest = rest.trim_start_matches(space);
        let end = rest.find([',', ';', '#', ' ', '\t', '\u{c}']).unwrap_or(rest.len());
        let (module, tail) = rest.split_at_checked(end)?;
        if module.is_empty()
            || !module.split('.').all(|part| {
                let mut bytes = part.bytes();
                bytes.next().is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
                    && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
            })
        {
            return None;
        }
        if module != "sqlite3" && modules::module_static(module).is_none() {
            return Some(module);
        }
        let tail = tail.trim_start_matches(space);
        if keyword != "import" || !(tail.is_empty() || tail.starts_with('#')) {
            return None;
        }
    }
    None
}

/// Attribute and method names the runtime implements on any object.
#[rustfmt::skip]
const ATTRS: &[&str] = &[
    "CRC", "__cause__", "__class__", "__context__", "__func__", "__init__", "__module__", "__name__", "__next__",
    "__qualname__", "__repr__", "__self__", "__str__", "__wrapped__", "absolute", "add", "add_note", "anchor",
    "append", "appendleft", "args", "as_integer_ratio", "as_posix", "astimezone", "bit_count", "bit_length",
    "cache_clear", "capitalize", "casefold", "center", "check_returncode", "chmod", "cleanup", "clear", "close",
    "closed", "cmd", "code", "colno", "comment", "compress_size", "compress_type", "conjugate", "copy", "count",
    "create_system", "ctime", "cwd", "date", "date_time", "day", "days", "decode", "default_factory", "denominator",
    "difference", "difference_update", "digest", "discard", "doc", "drive", "dst", "elements", "encode", "encoding",
    "end", "endpos", "endswith", "errno", "exists", "expandtabs", "expanduser", "extend", "extendleft",
    "external_attr", "extra", "fget", "fieldnames", "file_size", "filename", "filename2", "fileno", "find", "findall",
    "finditer", "flag_bits", "flags", "flush", "fold", "format", "from_bytes", "fromhex", "fromisoformat", "fromkeys",
    "fromordinal", "fromtimestamp", "fullmatch", "get", "getinfo", "getter", "getvalue", "glob", "group", "groupdict",
    "groups", "hardlink_to", "header_offset", "hex", "hexdigest", "home", "hour", "imag", "index", "infolist",
    "insert", "intersection", "intersection_update", "is_absolute", "is_dir", "is_file", "is_integer",
    "is_relative_to", "is_symlink", "isalnum", "isalpha", "isascii", "isatty", "isdecimal", "isdigit", "isdisjoint",
    "isidentifier", "islower", "isnumeric", "isoformat", "isoweekday", "isprintable", "isspace", "issubset",
    "issuperset", "istitle", "isupper", "items", "iterdir", "join", "joinpath", "keys", "line_num", "lineno", "ljust",
    "lower", "lstat", "lstrip", "maketrans", "match", "max", "maxlen", "microsecond", "microseconds", "min", "minute",
    "mkdir", "mode", "month", "most_common", "move_to_end", "msg", "name", "namelist", "now", "numerator", "open",
    "orig_filename", "output", "parent", "parents", "partition", "parts", "pattern", "pop", "popitem", "popleft",
    "pos", "re", "read", "read_bytes", "read_text", "readable", "readline", "readlines", "real", "relative_to",
    "remove", "removeprefix", "removesuffix", "rename", "replace", "resolve", "restkey", "restval", "returncode",
    "reverse", "rfind", "rglob", "rindex", "rjust", "rmdir", "root", "rotate", "rpartition", "rsplit", "rstrip",
    "samefile", "search", "second", "seconds", "seek", "seekable", "setdefault", "setter", "sort", "span", "split",
    "splitlines", "st_mode", "st_mtime", "st_size", "start", "startswith", "stat", "stderr", "stdout", "stem",
    "strerror", "strftime", "string", "strip", "strptime", "sub", "subn", "subtract", "suffix", "suffixes", "swapcase",
    "symlink_to", "symmetric_difference", "symmetric_difference_update", "tell", "testzip", "timeout", "timestamp",
    "title", "tm_hour", "tm_isdst", "tm_mday", "tm_min", "tm_mon", "tm_sec", "tm_wday", "tm_yday", "tm_year",
    "to_bytes", "today", "toordinal", "total", "total_seconds", "touch", "translate", "tzinfo", "tzname", "union",
    "unlink", "update", "upper", "utc", "utcoffset", "value", "values", "weekday", "with_name", "with_stem",
    "with_suffix", "with_traceback", "writable", "write", "write_bytes", "write_text", "writeheader", "writelines",
    "writerow", "writerows", "year", "zfill",
];

pub fn attr_supported(name: &str) -> bool {
    ATTRS.binary_search(&name).is_ok() || modules::MODULES.iter().any(|m| modules::has_attr(m, name))
}

fn shadowed(dir: &Path, module: &str) -> bool {
    let top = module.split('.').next().unwrap_or(module);
    dir.join(format!("{top}.py")).exists() || dir.join(top).is_dir()
}

fn display_file(mode: &Mode) -> String {
    match mode {
        Mode::File(path) => absolute(path).to_string_lossy().into_owned(),
        Mode::Command => "<string>".into(),
        Mode::Stdin => "<stdin>".into(),
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |d| d.join(path))
    }
}

// The tree-walker recurses deeply for nested Python calls.
const STACK_SIZE: usize = 512 << 20;

pub fn run(request: Request) -> Outcome {
    // Single-program launches avoid a thread and keep the allocator in
    // single-threaded mode. Each file in --check still needs fresh thread locals.
    #[cfg(all(target_os = "linux", target_pointer_width = "64", any(target_arch = "x86_64", target_arch = "aarch64")))]
    if !request.check_only {
        return on_interpreter_stack(|| run_inner(request));
    }
    std::thread::Builder::new().stack_size(STACK_SIZE).spawn(move || run_inner(request)).map_or_else(
        |_| Outcome::Fallback("could not start interpreter thread".into()),
        // A runtime panic may have happened after I/O. Never replay that run.
        |handle| handle.join().unwrap_or(Outcome::Exit(1)),
    )
}

#[cfg(all(target_os = "linux", target_pointer_width = "64", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn on_interpreter_stack(run: impl FnOnce() -> Outcome + std::panic::UnwindSafe) -> Outcome {
    // A multiple of all Linux base page sizes on these two architectures.
    const GUARD: usize = 64 << 10;
    const LEN: usize = GUARD + STACK_SIZE;
    let failed = || Outcome::Fallback("could not allocate interpreter stack".into());
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_STACK;
    // SAFETY: reserve a fresh anonymous mapping. No addresses are replaced.
    let region = unsafe { libc::mmap(std::ptr::null_mut(), LEN, libc::PROT_NONE, flags, -1, 0) };
    if region == libc::MAP_FAILED {
        return failed();
    }
    let base = region.cast::<u8>().wrapping_add(GUARD);
    // SAFETY: the writable range is entirely within our page-aligned mapping.
    let ready = !region.is_null()
        && unsafe { libc::mprotect(base.cast(), STACK_SIZE, libc::PROT_READ | libc::PROT_WRITE) } == 0;
    let result = ready.then(|| {
        let guarded = || std::panic::catch_unwind(run);
        // SAFETY: both ABIs grow down into a private, aligned 512 MiB range
        // above an inaccessible guard. The original stack stays live. Catch
        // inside the callback so no unwind crosses the stack switch.
        unsafe { psm::on_stack(base, STACK_SIZE, guarded) }
    });
    // SAFETY: back on the original stack, with only owned results or panic payloads.
    unsafe { libc::munmap(region, LEN) };
    match result {
        Some(Ok(outcome)) => outcome,
        Some(Err(_)) => Outcome::Exit(1), // Never replay after a possible effect.
        None => failed(),
    }
}

#[cfg(all(
    test,
    target_os = "linux",
    target_pointer_width = "64",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[test]
fn interpreter_panic_never_requests_a_replay() {
    let result = on_interpreter_stack(|| std::panic::resume_unwind(Box::new(())));
    assert!(matches!(result, Outcome::Exit(1)));
}

fn check(resolved: &resolve::Resolved, mode: &Mode) -> Result<Option<PathBuf>, String> {
    if let Some(name) = resolved.unbound.first() {
        return Err(format!("name '{name}' is not provided natively"));
    }
    let search_dir = if resolved.imports.is_empty() {
        None
    } else {
        match mode {
            Mode::File(path) => {
                std::fs::canonicalize(path).unwrap_or_else(|_| absolute(path)).parent().map(Path::to_path_buf)
            }
            _ => std::env::current_dir().ok(),
        }
    };
    for import in &resolved.imports {
        let module = &*import.module;
        if module != "__future__" && search_dir.as_deref().is_some_and(|d| shadowed(d, module)) {
            return Err(format!("module {module} is shadowed by a local file"));
        }
        if !modules::importable(module) && import.member.is_none() || modules::module_static(module).is_none() {
            return Err(format!("module {module} is not provided natively"));
        }
        if let Some(member) = &import.member
            && !modules::has_attr(module, member)
        {
            return Err(format!("{module}.{member} is not provided natively"));
        }
    }
    if let Some((module, attr)) = &resolved.missing {
        return Err(format!("{module}.{attr} is not provided natively"));
    }
    if !resolved.has_classes
        && let Some(attr) =
            resolved.attrs.iter().filter(|attr| !attr_supported(attr) && !resolved.user_attrs.contains(*attr)).min()
    {
        return Err(format!("attribute .{attr} is not provided natively"));
    }
    Ok(search_dir)
}

/// Ends a run whose output may differ from `CPython`'s: hand off when nothing has happened yet,
/// otherwise stop with an error rather than finish with a possibly wrong answer.
fn unreproducible(interp: &mut Interp, reason: &str) -> Outcome {
    if !interp.out.committed() {
        return Outcome::Fallback(reason.into());
    }
    interp.out.discard();
    interp.out.stderr_unchecked(
        format!("pr-ython: cannot continue natively after side effects ({reason}); rerun with PR_YTHON_DISABLE=1\n")
            .as_bytes(),
    );
    Outcome::Exit(1)
}

/// Reports the error in a program that does not parse, if `CPython`'s report is certain.
fn syntax_error(request: &Request) -> Option<Outcome> {
    if request.check_only || colored_traceback() {
        return None;
    }
    // A program on the command line gets a line break at its end.
    let end = if matches!(request.mode, Mode::Command) { "\n" } else { "" };
    let report = syntax::report(&format!("{}{end}", request.source), &display_file(&request.mode))?;
    let mut interp = Interp::new(Vec::new(), Vec::new());
    interp.write_stderr(&report);
    interp.out.finish().then_some(Outcome::Exit(1))
}

fn run_inner(request: Request) -> Outcome {
    let module = match parser::parse_module(&request.source) {
        Ok(module) => module,
        Err((line, message)) => {
            return syntax_error(&request).unwrap_or_else(|| Outcome::Fallback(format!("line {line}: {message}")));
        }
    };
    let warnings = lexer::take_warnings();
    let resolved = match resolve::resolve(&module) {
        Ok(resolved) => resolved,
        Err(message) => return Outcome::Fallback(message),
    };
    let search_dir = match check(&resolved, &request.mode) {
        Ok(directory) => directory,
        Err(message) => return Outcome::Fallback(message),
    };
    if request.check_only {
        return Outcome::Exit(0);
    }

    let file = display_file(&request.mode);
    let mut interp = Interp::new(resolved.globals, request.argv);
    interp.strict = request.strict;
    interp.out.strict = request.strict;
    interp.optimize = request.optimize;
    interp.script_dir = search_dir;

    for (line, ch) in warnings {
        let mut text = format!(
            "{file}:{line}: SyntaxWarning: \"\\{ch}\" is an invalid escape sequence. Such sequences will not work in the future. Did you mean \"\\\\{ch}\"? A raw string is also an option.\n"
        );
        if let Mode::File(_) = request.mode
            && let Some(src) = source_line(&request.source, line)
        {
            text.push_str("  ");
            text.push_str(src.trim_start());
            text.push('\n');
        }
        interp.write_stderr(&text);
    }
    interp.file.clone_from(&file);

    interp.set_global("__name__", Value::str("__main__"));
    if let Mode::File(path) = &request.mode {
        interp.set_global("__file__", Value::string(absolute(path).to_string_lossy().into_owned()));
    }
    let doc = match module.body.first().map(|s| &s.kind) {
        Some(ast::StmtKind::Expr(ast::Expr::Const(Value::Str(s)))) => Value::Str(s.clone()),
        _ => Value::None,
    };
    interp.set_global("__doc__", doc);

    let result = interp.run_module(&module, resolved.has_jit_sites);
    // CPython does so after a program from a file, and before it reports an exception.
    if !matches!(request.mode, Mode::Command) {
        interp.out.flush(2);
        interp.out.flush(1);
    }
    // A result that may differ from CPython's (a set order, a NaN identity) may have reached
    // the output, which was withheld from that point on.
    if let Some(reason) = value::unreproducible() {
        return unreproducible(&mut interp, reason);
    }
    if interp.out.overflowed {
        return Outcome::Fallback("native output buffer limit exceeded".into());
    }
    let code = match result {
        Ok(()) => 0,
        Err(Ex::Unsupported(reason)) => {
            if !interp.out.committed() {
                return Outcome::Fallback(reason);
            }
            interp.out.flush(1);
            interp.write_stderr(&format!(
                "pr-ython: cannot continue natively after side effects ({reason}); rerun with PR_YTHON_DISABLE=1\n"
            ));
            let _ = interp.out.finish();
            return Outcome::Exit(1);
        }
        Err(Ex::Py(exc)) if exc.kind == ExcKind::SystemExit => system_exit(&mut interp, &exc),
        Err(Ex::Py(exc)) => {
            let library = request.cpython.as_deref().and_then(library::directory);
            let program = Program { file: &file, source: &request.source, library: library.as_deref(), marker: None };
            if !report_exception(&mut interp, &exc, &request.mode, program) {
                return Outcome::Fallback(format!("uncaught {}: {}", exc.display_name(), exc.text()));
            }
            1
        }
    };
    interp.finalize();
    #[cfg(feature = "feedback")]
    feedback::dump();
    if !interp.out.finish() {
        return Outcome::Fallback("output that cannot be written".into());
    }
    if let Some(errno) = interp.out.failed_stdout
        && let Ex::Py(error) = Interp::stdout_error(errno)
    {
        let text =
            format!("Exception ignored while flushing sys.stdout:\n{}: {}\n", error.display_name(), error.text());
        interp.out.stderr_unchecked(text.as_bytes());
    }
    let code = if interp.out.failed_stdout.is_some() || interp.out.failed_stderr { 120 } else { code };
    // Writers and temporary directories are finalized above. Process teardown
    // can now reclaim the automatic interpreter heap without walking it.
    if !request.strict {
        std::mem::forget((interp, module));
    }
    Outcome::Exit(code)
}

fn system_exit(interp: &mut Interp, exc: &ExcObj) -> i32 {
    let code = exc.args.borrow().first().cloned().unwrap_or(Value::None);
    match code {
        Value::None => 0,
        Value::Int(status) => {
            let [low, mid_low, mid_high, high, ..] = status.to_le_bytes();
            i32::from_le_bytes([low, mid_low, mid_high, high])
        }
        Value::BigInt(_) => -1,
        Value::Bool(b) => i32::from(b),
        other => {
            let text = interp.str_value(&other).unwrap_or_else(|_| other.str_string());
            interp.write_stderr(&format!("{text}\n"));
            1
        }
    }
}

fn source_line(source: &str, line: u32) -> Option<&str> {
    source.lines().nth(usize::try_from(line.checked_sub(1)?).ok()?)
}

/// Whether `CPython` would color a traceback, which it decides from the environment first.
fn colored_traceback() -> bool {
    let set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    !set("NO_COLOR") && (set("FORCE_COLOR") || std::io::IsTerminal::is_terminal(&std::io::stderr()))
}

/// What a traceback shows besides the exception.
struct Program<'a> {
    file: &'a str,
    source: &'a str,
    /// `CPython`'s library, when its frames can be shown.
    library: Option<&'a Path>,
    marker: Option<String>,
}

/// Standard input has no source lines. Other programs need the failing expression's exact range.
fn report_exception(interp: &mut Interp, exc: &Rc<ExcObj>, mode: &Mode, mut program: Program<'_>) -> bool {
    if !matches!(mode, Mode::Stdin) {
        program.marker = traceback::file_marker(program.source, exc);
    }
    let reproducible = (matches!(mode, Mode::Stdin) || program.marker.is_some())
        && !colored_traceback()
        && exc.reproducible_traceback(program.library);
    if !interp.out.committed() && !reproducible {
        return false;
    }
    let mut text = String::new();
    format_exception(interp, &mut text, exc, &program, &mut Vec::new());
    interp.write_stderr(&text);
    true
}

fn format_exception(
    interp: &mut Interp,
    out: &mut String,
    exc: &Rc<ExcObj>,
    program: &Program<'_>,
    seen: &mut Vec<*const ExcObj>,
) {
    seen.push(Rc::as_ptr(exc));
    if let Some(cause) = exc.cause.borrow().as_ref() {
        if !seen.contains(&Rc::as_ptr(cause)) {
            format_exception(interp, out, cause, program, seen);
            out.push_str("\nThe above exception was the direct cause of the following exception:\n\n");
        }
    } else if !exc.suppress_context.get()
        && let Some(context) = exc.context.borrow().as_ref()
        && !seen.contains(&Rc::as_ptr(context))
    {
        format_exception(interp, out, context, program, seen);
        out.push_str("\nDuring handling of the above exception, another exception occurred:\n\n");
    }
    let Program { file, source, library, marker } = program;
    let frames = exc.traceback.borrow();
    if !frames.is_empty() {
        out.push_str("Traceback (most recent call last):\n");
        // A frame the same as the one above is shown three times, then counted.
        for group in frames.chunk_by(|above, below| above == below) {
            for (function, line) in group.iter().take(3) {
                let _ = writeln!(out, "  File \"{file}\", line {line}, in {function}");
                if *file != "<stdin>"
                    && let Some(text) = source_line(source, *line)
                {
                    let text = text.trim();
                    if !text.is_empty() {
                        let _ = writeln!(out, "    {text}");
                        if let Some(mark) = marker {
                            out.push_str(mark);
                        }
                    }
                }
            }
            if let more @ 1.. = group.len().saturating_sub(3) {
                let _ =
                    writeln!(out, "  [Previous line repeated {more} more time{}]", if more == 1 { "" } else { "s" });
            }
        }
        let below = exc.library.get().frames().and_then(|frames| library::format(frames, *library));
        out.push_str(&below.unwrap_or_default());
    }
    let message = match interp.str_value(&Value::Exc(exc.clone())) {
        Ok(message) => message,
        Err(Ex::Unsupported(_)) if exc.class.is_none() => exc.text(),
        Err(_) => "<exception str() failed>".to_string(),
    };
    let name = exc.display_name();
    if message.is_empty() {
        let _ = writeln!(out, "{name}");
    } else {
        let _ = writeln!(out, "{name}: {message}");
    }
}

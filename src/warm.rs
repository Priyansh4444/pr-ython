//! Copies of a `CPython` that has already made a script's imports.
//!
//! Starting `CPython` and importing matplotlib takes most of the time of a script that draws one
//! chart. With `pr-ython --warm on`, the first hand-off whose script begins with such imports
//! also starts a `CPython` that makes them and waits (warm.py). Later scripts that begin with the
//! same imports, under the same environment, each run in a fork of it, which then goes through
//! `CPython`'s own startup with the script's arguments, streams and directory.
//!
//! The launcher stays to pass on signals and the exit status. Whenever anything is unusual the
//! hand-off starts `CPython` as it always does: that is never wrong, only slower.

/// Modules of the standard library that import the same way whenever they are imported.
const STDLIB: &[&str] = &[
    "__future__",
    "argparse",
    "ast",
    "base64",
    "bisect",
    "calendar",
    "collections",
    "collections.abc",
    "contextlib",
    "copy",
    "csv",
    "dataclasses",
    "datetime",
    "decimal",
    "difflib",
    "enum",
    "errno",
    "fnmatch",
    "fractions",
    "functools",
    "glob",
    "gzip",
    "hashlib",
    "heapq",
    "hmac",
    "html",
    "html.parser",
    "http.client",
    "importlib",
    "importlib.machinery",
    "importlib.util",
    "inspect",
    "io",
    "ipaddress",
    "itertools",
    "json",
    "logging",
    "math",
    "operator",
    "os",
    "os.path",
    "pathlib",
    "pickle",
    "platform",
    "pprint",
    "random",
    "re",
    "shlex",
    "shutil",
    "signal",
    "socket",
    "sqlite3",
    "stat",
    "statistics",
    "string",
    "struct",
    "subprocess",
    "sys",
    "tarfile",
    "tempfile",
    "textwrap",
    "time",
    "tomllib",
    "traceback",
    "types",
    "typing",
    "unicodedata",
    "urllib",
    "urllib.error",
    "urllib.parse",
    "urllib.request",
    "uuid",
    "warnings",
    "xml.etree.ElementTree",
    "zipfile",
    "zlib",
];

/// Packages checked to import the same way in a warm copy, with all their submodules.
const PACKAGES: &[&str] = &["PIL", "matplotlib", "mpl_toolkits", "numpy", "reportlab"];

/// The import statements `source` begins with that name only modules known to be safe to
/// import early. `None` if starting `CPython` is just as good, because pr-ython provides all of
/// them itself, or necessary, because the script could tell a warm copy from a new interpreter.
pub fn imports(source: &str) -> Option<String> {
    // The garbage collector leaves what a warm copy began with alone, which these can notice.
    let noticed = |name: &str| source.match_indices(name).any(|(at, _)| is_word(source, at, name.len()));
    if ["gc", "weakref", "__del__"].into_iter().any(noticed) {
        return None;
    }
    let source = without_docstring(source.strip_prefix('\u{feff}').unwrap_or(source))?;
    let mut found = String::new();
    let mut worthwhile = false;
    'lines: for line in source.lines() {
        let code = line.split_once('#').map_or(line, |(code, _)| code);
        if code.starts_with([' ', '\t', '\x0c']) && !code.trim().is_empty() {
            break;
        }
        for statement in code.split(';').map(str::trim).filter(|statement| !statement.is_empty()) {
            let Some(modules) = known_modules(statement) else { break 'lines };
            worthwhile |= modules.iter().any(|module| !crate::py::is_native_module(module));
            found.push_str(statement);
            found.push('\n');
        }
    }
    worthwhile.then_some(found)
}

/// `source` after the string it may begin with; `None` if that takes a parser to find.
fn without_docstring(source: &str) -> Option<&str> {
    let mut code = source.trim_start_matches(['\n', '\r']);
    while code.starts_with('#') {
        code = code.split_once('\n')?.1.trim_start_matches(['\n', '\r']);
    }
    let Some(quotes) = ["\"\"\"", "'''"].into_iter().find(|quotes| code.starts_with(quotes)) else {
        return Some(source);
    };
    let (text, rest) = code.strip_prefix(quotes)?.split_once(quotes)?;
    let ends = rest.is_empty() || rest.starts_with(['\n', '\r']);
    (ends && !text.contains('\\')).then_some(rest)
}

fn is_word(source: &str, at: usize, length: usize) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    !source.get(..at).is_some_and(|before| before.ends_with(part))
        && !source.get(at.saturating_add(length)..).is_some_and(|after| after.starts_with(part))
}

/// The modules `statement` imports, if it imports only known ones. Choosing the matplotlib
/// backend that needs no display counts as an import of nothing.
fn known_modules(statement: &str) -> Option<Vec<&str>> {
    if matches!(statement, "matplotlib.use(\"Agg\")" | "matplotlib.use('Agg')") {
        return Some(Vec::new());
    }
    let known = |module: &str| {
        let mut parts = module.split('.');
        STDLIB.contains(&module)
            || parts.next().is_some_and(|package| PACKAGES.contains(&package)) && parts.all(is_name)
    };
    let (keyword, rest) = statement.split_once(' ')?;
    if keyword == "import" {
        return rest.split(',').map(|item| without_alias(item).filter(|module| known(module))).collect();
    }
    let (module, names) = rest.split_once(" import ").filter(|_| keyword == "from")?;
    let module = Some(module.trim()).filter(|module| known(module))?;
    names.split(',').all(|item| without_alias(item).is_some_and(is_name)).then(|| vec![module])
}

/// The `name` of `name` or `name as alias`.
fn without_alias(item: &str) -> Option<&str> {
    let mut words = item.split_whitespace();
    let name = words.next()?;
    match (words.next(), words.next(), words.next()) {
        (None, ..) => Some(name),
        (Some("as"), Some(alias), None) if is_name(alias) => Some(name),
        _ => None,
    }
}

fn is_name(text: &str) -> bool {
    text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::ExitCode;

    pub const fn enabled() -> bool {
        false
    }

    pub const fn run(_: &Path, _: &[OsString], _: &str) -> Option<ExitCode> {
        None
    }

    pub fn command(_: &[OsString]) -> ExitCode {
        eprintln!("error[PRY008]: --warm needs Linux");
        ExitCode::from(2)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::env;
    use std::ffi::{OsStr, OsString};
    use std::fs;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};
    use std::time::Duration;

    use sha1::{Digest, Sha1};

    const SERVER: &str = include_str!("warm.py");
    /// The program of a waiting `CPython`, which its startup configuration is searched for.
    const PROGRAM: &str = "'pr-ython warm copy'";
    /// Waiting interpreters to keep. Each holds its imports in memory: 10 MB to 80 MB.
    const KEPT: usize = 6;
    /// How long starting one may take, and how long one that failed is left alone.
    const STARTING: Duration = Duration::from_secs(60);
    const FAILED: Duration = Duration::from_secs(3600);
    /// The signals a script can be sent, other than those that cannot be passed on.
    const SIGNALS: [libc::c_int; 7] =
        [libc::SIGHUP, libc::SIGINT, libc::SIGQUIT, libc::SIGTERM, libc::SIGUSR1, libc::SIGUSR2, libc::SIGALRM];

    /// The file whose presence turns this on.
    fn switch() -> Option<PathBuf> {
        let home = env::var_os("HOME").filter(|home| !home.is_empty())?;
        Some(Path::new(&home).join(".local/share/pr-ython/warm"))
    }

    pub fn enabled() -> bool {
        switch().is_some_and(|file| file.exists())
    }

    /// Where the sockets live: private to the user, and emptied when they log out.
    fn runtime_dir() -> Option<PathBuf> {
        let parent = PathBuf::from(env::var_os("XDG_RUNTIME_DIR")?);
        // SAFETY: reads the calling process's user id.
        let user = unsafe { libc::geteuid() };
        let info = fs::metadata(&parent).ok()?;
        if !parent.is_absolute() || info.uid() != user || info.mode() & 0o77 != 0 {
            return None;
        }
        Some(parent.join("pr-ython"))
    }

    /// Runs a script, given by `CPython`'s arguments and its leading `imports`, in a copy of a
    /// waiting `interpreter`, if one is ready. If none is, starts one for the next script like it.
    pub fn run(interpreter: &Path, args: &[OsString], imports: &str) -> Option<ExitCode> {
        if let Some(reason) = unusual_streams() {
            explain(&format!("no warm copy: {reason}"));
            return None;
        }
        let Some(directory) = runtime_dir() else {
            explain("no warm copy: XDG_RUNTIME_DIR is not a private directory");
            return None;
        };
        let base = directory.join(key(interpreter, imports)?);
        match UnixStream::connect(base.with_extension("sock")) {
            Ok(stream) => match hand_over(stream, args) {
                Ok(code) => Some(code),
                Err(error) => {
                    explain(&format!("no warm copy: {error}"));
                    None
                }
            },
            Err(error) => {
                if error.kind() == io::ErrorKind::ConnectionRefused {
                    let _ = fs::remove_file(base.with_extension("sock"));
                }
                match prepare(&directory, &base, interpreter, imports) {
                    Ok(()) => explain("warming a copy for the next script with these imports"),
                    Err(error) => explain(&format!("no warm copy: {error}")),
                }
                None
            }
        }
    }

    fn explain(note: &str) {
        if env::var_os("PR_YTHON_EXPLAIN").is_some() {
            eprintln!("  note: {note}");
        }
    }

    /// Why a copy, which gets only streams 0 to 2 and lives in a session of its own, would
    /// differ: another open file, or a terminal.
    fn unusual_streams() -> Option<String> {
        // SAFETY: these only ask about descriptors.
        let flags = |fd| unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if let Some(fd) = (0..3).find(|fd| flags(*fd) < 0) {
            return Some(format!("stream {fd} is closed"));
        }
        // SAFETY: as above.
        let terminal = (0..3).any(|fd| unsafe { libc::isatty(fd) } != 0)
            || fs::OpenOptions::new().read(true).custom_flags(libc::O_NOCTTY).open("/dev/tty").is_ok();
        if terminal {
            return Some("it would not be in this terminal".to_owned());
        }
        let Ok(entries) = fs::read_dir("/proc/self/fd") else { return Some("/proc is missing".to_owned()) };
        entries.flatten().find_map(|entry| {
            let fd = entry.file_name().to_str()?.parse::<RawFd>().ok()?;
            let inherited = fd > 2 && flags(fd) & libc::FD_CLOEXEC == 0;
            inherited.then(|| format!("it would not inherit descriptor {fd}, {:?}", fs::read_link(entry.path())))
        })
    }

    /// Names the interpreter, imports and environment that a warm copy is made of.
    fn key(interpreter: &Path, imports: &str) -> Option<String> {
        let mut hash = Sha1::new();
        let mut add = |part: &[u8]| {
            hash.update(part.len().to_le_bytes());
            hash.update(part);
        };
        let info = fs::metadata(interpreter).ok()?;
        add(SERVER.as_bytes());
        add(interpreter.as_os_str().as_bytes());
        add(&info.ino().to_le_bytes());
        add(&info.mtime_nsec().wrapping_add(info.mtime()).to_le_bytes());
        add(imports.as_bytes());
        let mut environment: Vec<_> = env::vars_os()
            .filter(|(name, _)| !matches!(name.as_bytes(), b"_" | b"SHLVL" | b"PWD" | b"OLDPWD"))
            .collect();
        environment.sort_unstable();
        for (name, value) in environment {
            add(name.as_bytes());
            add(value.as_bytes());
        }
        Some(format!("{:x}", hash.finalize()))
    }

    fn age(path: &Path) -> Option<Duration> {
        fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()
    }

    /// Starts an interpreter that makes the imports and waits at `base`.
    fn prepare(directory: &Path, base: &Path, interpreter: &Path, imports: &str) -> io::Result<()> {
        if age(&base.with_extension("bad")).is_some_and(|age| age < FAILED) {
            return Err(io::Error::other("these imports could not be prepared"));
        }
        let boot = directory.join("boot");
        fs::DirBuilder::new().recursive(true).mode(0o700).create(&boot)?;
        let lock = base.with_extension("imports");
        if age(&lock).is_some_and(|age| age > STARTING) {
            fs::remove_file(&lock)?;
        }
        // Creating it keeps two launchers from starting the same interpreter.
        fs::OpenOptions::new().write(true).create_new(true).open(&lock)?.write_all(imports.as_bytes())?;
        make_room(directory)?;
        let server = boot.join("sitecustomize.py");
        if fs::read(&server).ok().as_deref() != Some(SERVER.as_bytes()) {
            let written = base.with_extension("py");
            fs::write(&written, SERVER)?;
            fs::rename(&written, &server)?;
        }
        // Through a launcher that exits at once: a script must not find a child it did not start.
        Command::new(env::current_exe()?)
            .args([OsStr::new("--warm"), OsStr::new("start"), base.as_os_str(), interpreter.as_os_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(drop)
    }

    /// Dismisses the copies used least recently. One whose socket is gone exits by itself.
    fn make_room(directory: &Path) -> io::Result<()> {
        let mut waiting = waiting(directory)?;
        waiting.sort_unstable();
        let excess = waiting.len().saturating_add(1).saturating_sub(KEPT);
        for (_, socket) in waiting.into_iter().rev().take(excess) {
            fs::remove_file(socket)?;
        }
        Ok(())
    }

    /// The sockets of waiting interpreters, with how long ago each was used.
    fn waiting(directory: &Path) -> io::Result<Vec<(Duration, PathBuf)>> {
        let sockets = fs::read_dir(directory)?.flatten().map(|entry| entry.path());
        Ok(sockets
            .filter(|path| path.extension() == Some(OsStr::new("sock")))
            .map(|path| (age(&path).unwrap_or_default(), path))
            .collect())
    }

    fn start(base: &Path, interpreter: &Path) -> io::Result<()> {
        let output = fs::File::create(base.with_extension("out"))?;
        // SAFETY: gives this process a session of its own, which the interpreter inherits.
        unsafe { libc::setsid() };
        Command::new(interpreter)
            .args(["-c", PROGRAM])
            .env("PR_YTHON_WARM_BASE", base)
            .env("PYTHONPATH", base.with_file_name("boot"))
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .spawn()
            .map(drop)
    }

    /// Has the waiting interpreter run the script that `args` names. Fails, with nothing run,
    /// if it declines.
    fn hand_over(mut stream: UnixStream, args: &[OsString]) -> io::Result<ExitCode> {
        let directory = fs::File::open(".")?;
        let mut fields = vec![args.len().to_string().into_bytes()];
        fields.extend(args.iter().map(|arg| arg.as_bytes().to_vec()));
        fields.extend(env::vars_os().map(|(mut name, value)| {
            name.push("=");
            name.push(value);
            name.into_vec()
        }));
        let body = fields.join(&0);
        let mut message = u64::try_from(body.len()).map_err(io::Error::other)?.to_le_bytes().to_vec();
        message.extend(body);
        let sent = send_descriptors(&stream, &message, [0, 1, 2, directory.as_raw_fd()])?;
        stream.write_all(message.get(sent..).unwrap_or_default())?;
        let mut answer = [0];
        stream.read_exact(&mut answer)?;
        if answer != *b"R" {
            let mut reason = String::new();
            stream.read_to_string(&mut reason)?;
            return Err(io::Error::other(reason));
        }
        explain("running in a warm copy of CPython");
        Ok(follow(stream))
    }

    /// Passes signals on to a running script until it ends, then ends as it did.
    fn follow(mut stream: UnixStream) -> ExitCode {
        // Without a file to read signals from, they end this process, and so the script.
        let signals = receive_signals().ok();
        loop {
            let watch = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            let mut ready = [watch(stream.as_raw_fd()), watch(signals.as_ref().map_or(-1, AsRawFd::as_raw_fd))];
            // SAFETY: two valid entries.
            if unsafe { libc::poll(ready.as_mut_ptr(), 2, -1) } < 0 {
                continue;
            }
            let [ended, signalled] = ready;
            let mut signal = [0; size_of::<libc::signalfd_siginfo>()];
            if signalled.revents != 0
                && let Some(mut signals) = signals.as_ref()
                && signals.read_exact(&mut signal).is_ok()
            {
                // Begins with the signal's number, all of them small. The script may have ended.
                let _ = stream.write_all(signal.get(..1).unwrap_or_default());
            }
            if ended.revents != 0 {
                break;
            }
        }
        let mut status = [0; 5];
        if stream.read_exact(&mut status).is_err() {
            eprintln!("error[PRY009]: the interpreter that ran this script was killed");
            return ExitCode::from(137);
        }
        let [_, status @ ..] = status;
        end_like(i32::from_le_bytes(status))
    }

    /// Holds back the signals that are passed on, and opens a file to read them from.
    fn receive_signals() -> io::Result<fs::File> {
        // SAFETY: `set` is plain data that `sigemptyset` fills in, and the descriptor is new.
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&raw mut set);
            for signal in SIGNALS {
                libc::sigaddset(&raw mut set, signal);
            }
            libc::sigprocmask(libc::SIG_BLOCK, &raw const set, std::ptr::null_mut());
            let fd = libc::signalfd(-1, &raw const set, libc::SFD_CLOEXEC);
            if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(fs::File::from_raw_fd(fd)) }
        }
    }

    /// Ends as the script did: with its exit code, or killed by the same signal.
    fn end_like(status: libc::c_int) -> ExitCode {
        if libc::WIFSIGNALED(status) {
            let signal = libc::WTERMSIG(status);
            let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            // SAFETY: plain calls; the script has already left any core file.
            unsafe {
                libc::setrlimit(libc::RLIMIT_CORE, &raw const none);
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&raw mut set);
                libc::sigaddset(&raw mut set, signal);
                libc::signal(signal, libc::SIG_DFL);
                libc::sigprocmask(libc::SIG_UNBLOCK, &raw const set, std::ptr::null_mut());
                libc::raise(signal);
            }
        }
        let [code, ..] = libc::WEXITSTATUS(status).to_le_bytes();
        ExitCode::from(code)
    }

    /// Sends the start of `message` together with the descriptors. Returns how much it sent.
    fn send_descriptors(stream: &UnixStream, message: &[u8], fds: [RawFd; 4]) -> io::Result<usize> {
        // Room for a header and four descriptors, aligned as a header must be.
        let mut control = [0u64; 8];
        let mut part = libc::iovec { iov_base: message.as_ptr().cast_mut().cast(), iov_len: message.len() };
        let size = u32::try_from(size_of_val(&fds)).map_err(io::Error::other)?;
        // SAFETY: `header` points at live buffers of the stated sizes; `control` has the room
        // CMSG_SPACE asks for, so the first header and its data lie inside it.
        let sent = unsafe {
            let mut header: libc::msghdr = std::mem::zeroed();
            header.msg_iov = &raw mut part;
            header.msg_iovlen = 1;
            header.msg_control = control.as_mut_ptr().cast();
            header.msg_controllen = usize::try_from(libc::CMSG_SPACE(size)).map_err(io::Error::other)?;
            let first = libc::CMSG_FIRSTHDR(&raw const header);
            (*first).cmsg_level = libc::SOL_SOCKET;
            (*first).cmsg_type = libc::SCM_RIGHTS;
            (*first).cmsg_len = usize::try_from(libc::CMSG_LEN(size)).map_err(io::Error::other)?;
            std::ptr::copy_nonoverlapping(fds.as_ptr(), libc::CMSG_DATA(first).cast(), fds.len());
            libc::sendmsg(stream.as_raw_fd(), &raw const header, 0)
        };
        usize::try_from(sent).map_err(|_| io::Error::last_os_error())
    }

    pub fn command(args: &[OsString]) -> ExitCode {
        let result = match args {
            [action] if action == "on" => turn_on(),
            [action] if action == "off" => turn_off(),
            [action] if action == "status" => status(),
            [action, base, interpreter] if action == "start" => start(Path::new(base), Path::new(interpreter)),
            _ => Err(io::Error::new(io::ErrorKind::InvalidInput, "expected --warm on, --warm off or --warm status")),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("error[PRY008]: {error}");
                ExitCode::from(2)
            }
        }
    }

    fn switch_file() -> io::Result<PathBuf> {
        switch().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))
    }

    fn turn_on() -> io::Result<()> {
        let file = switch_file()?;
        if let Some(directory) = file.parent() {
            fs::create_dir_all(directory)?;
        }
        fs::write(file, "")?;
        if runtime_dir().is_none() {
            eprintln!("warning: XDG_RUNTIME_DIR is not set to a private directory, so nothing will be kept warm");
        }
        status()
    }

    fn turn_off() -> io::Result<()> {
        match fs::remove_file(switch_file()?) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        if let Some(directory) = runtime_dir().filter(|directory| directory.is_dir()) {
            for (_, socket) in waiting(&directory)? {
                fs::remove_file(socket)?;
            }
        }
        status()
    }

    fn status() -> io::Result<()> {
        let waiting = runtime_dir().and_then(|directory| waiting(&directory).ok()).unwrap_or_default();
        let state = if enabled() { "on" } else { "off" };
        writeln!(io::stdout(), "warm copies are {state}; {} interpreters are waiting", waiting.len())
    }
}

pub use platform::{command, enabled, run};

#[cfg(test)]
mod tests {
    use super::imports;

    #[test]
    fn only_known_leading_imports_are_prepared() {
        let prepared = |source: &str| imports(source).unwrap_or_default();
        assert_eq!(prepared("import numpy as np\nx = 1\nimport json\n"), "import numpy as np\n");
        assert_eq!(
            prepared(
                "#!/usr/bin/env python3\n\"\"\"What it does.\n\nimport os\n\"\"\"\n\nimport sys, PIL.Image  # both\n"
            ),
            "import sys, PIL.Image\n"
        );
        assert_eq!(
            prepared("import matplotlib; matplotlib.use('Agg')\nfrom matplotlib import pyplot as plt, cm\nplt.plot()"),
            "import matplotlib\nmatplotlib.use('Agg')\nfrom matplotlib import pyplot as plt, cm\n"
        );
        // Whatever follows an unknown module may depend on it.
        assert_eq!(prepared("import sqlite3\nimport settings\nimport numpy\n"), "import sqlite3\n");
        assert_eq!(prepared("import sqlite3\nif x:\n    import numpy\n"), "import sqlite3\n");
        for left_alone in [
            "import numpy, gc\n",
            "import numpy\nclass A:\n    def __del__(self): pass\n",
            "\"\"\"one\"\"\" + x\nimport numpy\n",
            "",
            "import settings, numpy\n",
            "from numpy import (\n    array)\n",
            "from numpy import\n",
            "from . import numpy\n",
            "import numpy.x-y\n",
            "import numpy as a.b\n",
            "x = 1\nimport numpy\n",
            "import json, sys\n",
        ] {
            assert_eq!(imports(left_alone), None, "{left_alone}");
        }
    }
}

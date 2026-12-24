//! Helpers shared by the integration tests.

use std::cell::RefCell;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

pub const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");

/// PATH without directories whose `python3` or `python` is a pr-ython launcher, such as the
/// shims install.sh adds, so that `python3` in a test is always the reference `CPython`.
pub fn reference_path() -> OsString {
    let path = env::var_os("PATH").unwrap_or_default();
    let kept: Vec<_> = env::split_paths(&path)
        .filter(|dir| {
            !["python3", "python"].iter().any(|name| {
                fs::canonicalize(dir.join(name))
                    .is_ok_and(|target| target.file_name().is_some_and(|file| file == "pr-ython"))
            })
        })
        .collect();
    env::join_paths(kept).unwrap()
}

/// A directory of its own for a test, which disappears with this.
pub struct Fixture(pub PathBuf);

impl Fixture {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("pr-ython-test-{}-{number}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A command without settings of `CPython`, of pr-ython or of an environment around the tests.
pub fn clean_command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    for (name, _) in env::vars_os() {
        let bytes = name.as_encoded_bytes();
        if bytes.starts_with(b"PYTHON")
            || bytes.starts_with(b"PR_YTHON")
            || matches!(name.to_str(), Some("FASTPYTHON_DISABLE" | "VIRTUAL_ENV" | "CONDA_PREFIX" | "BASH_ENV"))
        {
            command.env_remove(name);
        }
    }
    command.env("PATH", reference_path());
    command
}

pub fn run_with_input(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // A program that ends without reading its input closes the pipe.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

/// A `CPython` process that runs programs in forks of itself.
struct Reference {
    server: Child,
    streams: Fixture,
}

impl Reference {
    fn new() -> Self {
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/suite/reference.py");
        let mut command = clean_command("python3");
        command.arg(script).stdin(Stdio::piped()).stdout(Stdio::piped());
        Self { server: command.spawn().unwrap(), streams: Fixture::new() }
    }

    fn run(&mut self, command: &Command, input: &[u8], stdout: &Path) -> Output {
        let streams = self.streams.0.clone();
        fs::write(streams.join("in"), input).unwrap();
        let directory = command.get_current_dir().map_or_else(|| env::current_dir().unwrap(), Path::to_path_buf);
        let changes: Vec<OsString> =
            command.get_envs().filter_map(|(name, value)| Some([name, value?].join(OsStr::new("=")))).collect();
        let count = OsString::from(changes.len().to_string());
        let mut request = Vec::new();
        for field in [streams.as_os_str(), stdout.as_os_str(), directory.as_os_str(), &count]
            .into_iter()
            .chain(changes.iter().map(OsString::as_os_str))
            .chain(command.get_args())
        {
            request.extend_from_slice(field.as_bytes());
            request.push(0);
        }
        let mut requests = self.server.stdin.as_ref().unwrap();
        writeln!(requests, "{}", request.len()).unwrap();
        requests.write_all(&request).unwrap();
        let mut status = [0; 4];
        self.server.stdout.as_mut().unwrap().read_exact(&mut status).unwrap();
        Output {
            status: ExitStatus::from_raw(i32::from_le_bytes(status)),
            stdout: if stdout.as_os_str().is_empty() { fs::read(streams.join("out")).unwrap() } else { Vec::new() },
            stderr: fs::read(streams.join("err")).unwrap(),
        }
    }
}

impl Drop for Reference {
    fn drop(&mut self) {
        drop(self.server.stdin.take());
        let _ = self.server.wait();
    }
}

/// What `python3` answers to `command`, from a fork of an interpreter that runs already, with
/// its output in the file `stdout` if that is not empty.
pub fn forked_to(command: &Command, input: &[u8], stdout: &Path) -> Output {
    thread_local! {
        static REFERENCE: RefCell<Reference> = RefCell::new(Reference::new());
    }
    assert_eq!(command.get_program(), "python3");
    REFERENCE.with_borrow_mut(|reference| reference.run(command, input, stdout))
}

/// How to run a command with an input.
pub type Run = fn(&mut Command, &[u8]) -> Output;

/// What `CPython` makes of a program that pr-ython gave the results `actual` for: `run` with a
/// fork, and where that differs from any of them, with an interpreter of its own, which decides.
pub fn reference<T: PartialEq>(actual: &[&T], run: impl Fn(Run) -> T) -> T {
    let quick = run(|command, input| forked_to(command, input, Path::new("")));
    if actual.iter().all(|actual| **actual == quick) { quick } else { run(run_with_input) }
}

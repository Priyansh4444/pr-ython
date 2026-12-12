//! Scripts run in a copy of a warm interpreter must behave as in one that was just started.
#![cfg(target_os = "linux")]

use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");
const NOTE: &str = "running in a warm copy of CPython";

/// A home with warm copies on, a runtime directory for their sockets and a working directory.
struct Setting(PathBuf);

impl Setting {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("pr-ython-warm-{}-{name}", std::process::id()));
        fs::create_dir_all(root.join("run")).unwrap();
        fs::create_dir(root.join("work")).unwrap();
        fs::set_permissions(root.join("run"), fs::Permissions::from_mode(0o700)).unwrap();
        let setting = Self(root);
        assert!(setting.command(BIN).args(["--warm", "on"]).output().unwrap().status.success());
        setting
    }

    /// `program` with the same environment and, like an agent's commands, no terminal. It does
    /// not inherit the files that some test runners leave open, which rule out a warm copy.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .env_clear()
            .env("PATH", common::reference_path())
            .env("HOME", &self.0)
            .env("XDG_RUNTIME_DIR", self.0.join("run"))
            .env("PR_YTHON_EXPLAIN", "1")
            .current_dir(self.0.join("work"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: both may be called between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, libc::CLOSE_RANGE_CLOEXEC);
                Ok(())
            })
        };
        command
    }

    /// pr-ython as the `python3` on PATH.
    fn launcher(&self) -> Command {
        let mut command = self.command(BIN);
        command.args(["--as", "python3"]);
        command
    }

    /// The `CPython` it hands off to.
    fn reference(&self) -> Command {
        let path = self.launcher().arg("--cpython-path").output().unwrap().stdout;
        self.command(String::from_utf8(path).unwrap().trim_end())
    }

    /// Runs `args` until a warm copy does it.
    fn warm(&self, args: &[&str], input: &str) -> (ExitStatus, String, String) {
        let start = Instant::now();
        loop {
            let (status, stdout, stderr) = finish(self.launcher().args(args), input);
            if stderr.contains(NOTE) {
                let script = stderr.split_inclusive('\n').filter(|line| !line.starts_with("  note: "));
                return (status, stdout, script.collect());
            }
            assert!(start.elapsed() < Duration::from_secs(30), "no warm copy: {stderr}\n{}", self.leftovers());
            sleep(Duration::from_millis(50));
        }
    }

    /// What interpreters that could not be prepared wrote.
    fn leftovers(&self) -> String {
        let mut found = String::new();
        for entry in fs::read_dir(self.0.join("run/pr-ython")).into_iter().flatten().flatten() {
            writeln!(found, "{}: {:?}", entry.path().display(), fs::read_to_string(entry.path())).unwrap();
        }
        found
    }
}

impl Drop for Setting {
    fn drop(&mut self) {
        let _ = self.command(BIN).args(["--warm", "off"]).output();
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn finish(command: &mut Command, input: &str) -> (ExitStatus, String, String) {
    let mut child = command.stdin(Stdio::piped()).spawn().unwrap();
    // A program that ends without reading its input closes the pipe.
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let output = child.wait_with_output().unwrap();
    (output.status, String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap())
}

/// Warm copies refuse confined processes, which a test run in a container is, and those that
/// were started with signals ignored, other than SIGPIPE.
fn confined() -> bool {
    let status = fs::read_to_string("/proc/thread-self/status").unwrap();
    let signals = |name| {
        let mask = status.lines().find_map(|line| line.strip_prefix(name)).unwrap();
        u64::from_str_radix(mask.trim(), 16).unwrap() & !(1 << 12)
    };
    let confined = !status.contains("NoNewPrivs:\t0\n")
        || !status.contains("Seccomp:\t0\n")
        || signals("SigIgn:") != 0
        || signals("SigBlk:") != 0;
    if confined {
        eprintln!("skipped: this process is confined");
    }
    confined
}

const PROGRAMS: &[&str] = &[
    "def f(x):\n    return x / 0\nf(1)\n",
    "print('no newline', end='')\nsys.exit(7)\n",
    "raise SystemExit('a message é')\n",
    "raise KeyboardInterrupt\n",
    "import os\nprint('lost')\nos._exit(9)\n",
    "import os\nos.abort()\n",
    "import os, signal\nos.kill(os.getpid(), signal.SIGTERM)\n",
    "import atexit\natexit.register(print, 'bye')\nsys.stderr.write('e\\n')\n",
    "print(sys.argv, sys.orig_argv, sys.path, sys.flags, __name__, sorted(globals()))\n",
    "print(sorted(sys.modules), list(sys.__dict__), len(sys.path), sys.meta_path, sys.warnoptions)\n",
    "import os\nprint(sorted(os.environ.items()), os.getcwd(), os.umask(0))\n",
    // Some builds of libffi keep the file they are in open: their own, or the interpreter's.
    "import os\nfor fd in range(3, 50):\n    try: name = os.readlink(f'/proc/self/fd/{fd}')\n    \
     except OSError: continue\n    if name != os.path.realpath(sys.executable) and 'libffi' not in name: print(fd, name)\n",
    "print(open('/proc/self/cmdline').read().split('\\0'), open('/proc/self/environ').read().split('\\0'))\n",
    "for s in (sys.stdin, sys.stdout, sys.stderr, sys.__stdout__):\n    print(s, s.errors, s.line_buffering, s.buffer, s.fileno())\n",
    "print(sys.stdin.read())\n",
    "import subprocess\nprint(subprocess.run(['sh', '-c', 'echo out; exit 3'], capture_output=True))\n",
    "import threading\nt = threading.Thread(target=print, args=('in', 'thread'))\nt.start(); t.join()\nprint(threading.enumerate()[0].name)\n",
    "import helper\nprint(helper.VALUE)\n",
    "c = sqlite3.connect(':memory:')\nprint(c.execute('select 1 + 1').fetchall())\nc.execute('select nope')\n",
    "def broken(:\n",
];

#[test]
fn warm_copies_behave_like_a_new_interpreter() {
    if confined() {
        return;
    }
    let setting = Setting::new("same");
    let work = setting.0.join("work");
    fs::write(work.join("helper.py"), "VALUE = 'from beside the script'\n").unwrap();
    let mut failures = String::new();
    for program in PROGRAMS {
        let code = format!("import sqlite3, sys\n{program}");
        fs::write(work.join("script.py"), &code).unwrap();
        let path = work.join("script.py");
        let forms: [(&[&str], &str); 5] = [
            (&["-c", &code, "x", "y z"], "input"),
            (&["-", "x"], &code),
            (&[], &code),
            (&["script.py", "x"], "input"),
            (&[path.to_str().unwrap()], "input"),
        ];
        for (args, input) in forms {
            let expected = finish(setting.reference().args(args), input);
            let actual = setting.warm(args, input);
            if actual != expected {
                writeln!(failures, "{args:?} {code}\n     warm {actual:?}\n expected {expected:?}").unwrap();
            }
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

#[test]
fn warm_matplotlib_matches_fresh_pngs_and_starts_without_figures() {
    if confined() {
        return;
    }
    let setting = Setting::new("plots");
    let probe = setting
        .reference()
        .args(["-c", "import importlib.util; print(importlib.util.find_spec('matplotlib') is not None)"])
        .output()
        .unwrap();
    assert!(probe.status.success(), "{probe:?}");
    if probe.stdout == b"False\n" {
        eprintln!("skipped: optional matplotlib unavailable");
        return;
    }
    // Leave the figure open and change a global default. Neither should affect the next script.
    let code = r"import matplotlib
matplotlib.use('Agg')
from matplotlib import pyplot as plt
import hashlib, io, sys
print(plt.get_fignums(), plt.rcParams['lines.linewidth'])
plt.rcParams['lines.linewidth'] = float(sys.argv[1])
fig, ax = plt.subplots(figsize=(3, 2), dpi=80)
ax.plot([1, 3, 2])
data = io.BytesIO()
fig.savefig(data, format='png')
print(hashlib.sha256(data.getvalue()).hexdigest())
";
    for width in ["2", "5", "2"] {
        let args = ["-c", code, width];
        let expected = finish(setting.reference().args(args), "");
        assert!(expected.0.success(), "{expected:?}");
        assert_eq!(setting.warm(&args, ""), expected);
    }
}

fn first_line(child: &mut Child) -> String {
    let mut line = Vec::new();
    let mut byte = [0];
    while child.stdout.as_mut().unwrap().read(&mut byte).unwrap() == 1 && byte != *b"\n" {
        line.extend(byte);
    }
    String::from_utf8(line).unwrap()
}

#[test]
fn signals_reach_the_script() {
    if confined() {
        return;
    }
    let setting = Setting::new("signals");
    let code = "import sqlite3, signal, sys, time, os\n\
                signal.signal(signal.SIGUSR1, lambda *_: sys.exit(5))\n\
                print(os.getpid(), flush=True)\ntime.sleep(30)\n";
    setting.warm(&["-c", &code.replace("30", "0")], "");
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGUSR1] {
        let outcome = |mut command: Command| {
            let mut child = command.args(["-c", code]).spawn().unwrap();
            first_line(&mut child);
            // SAFETY: signals our own child.
            unsafe { libc::kill(child.id().try_into().unwrap(), signal) };
            child.wait().unwrap()
        };
        assert_eq!(outcome(setting.launcher()), outcome(setting.reference()), "signal {signal}");
    }
    let mut child = setting.launcher().args(["-c", code]).spawn().unwrap();
    let script = PathBuf::from("/proc").join(first_line(&mut child));
    assert!(script.exists());
    child.kill().unwrap();
    child.wait().unwrap();
    let start = Instant::now();
    while script.exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "the script outlived its launcher");
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn files_that_change_what_is_imported_are_noticed() {
    if confined() {
        return;
    }
    let setting = Setting::new("shadow");
    let args = ["-c", "import sqlite3, json\nprint(json.__file__[-12:])\n"];
    setting.warm(&args, "");
    let shadow = setting.0.join("work/json.py");
    fs::write(&shadow, "print('mine')\n").unwrap();
    let (_, stdout, stderr) = finish(setting.launcher().args(args), "");
    assert!(stdout.starts_with("mine\n") && !stderr.contains(NOTE), "{stdout} {stderr}");
    fs::remove_file(shadow).unwrap();
    setting.warm(&args, "");
    // Other imports, or another environment, must not meet the same copy.
    let (_, _, stderr) = finish(setting.launcher().args(args).env("LANG", "C"), "");
    assert!(!stderr.contains(NOTE), "{stderr}");
}

#[test]
fn copies_do_not_share_random_state() {
    if confined() {
        return;
    }
    let setting = Setting::new("random");
    let code = "import random, sqlite3, tempfile, uuid, os\n\
                print(random.random(), tempfile.mktemp(), uuid.uuid4(), os.urandom(4), sep='\\n')\n";
    let args = ["-c", code];
    let ((_, first, _), (_, second, _)) = (setting.warm(&args, ""), setting.warm(&args, ""));
    assert_eq!(first.lines().count(), 4);
    assert!(first.lines().zip(second.lines()).all(|(one, other)| one != other), "{first}{second}");
}

#[test]
fn it_is_off_by_default_and_can_be_turned_off() {
    let setting = Setting::new("switch");
    let args = ["-c", "import sqlite3\nprint(1)\n"];
    let off = setting.command(BIN).args(["--warm", "off"]).output().unwrap();
    assert!(String::from_utf8(off.stdout).unwrap().starts_with("warm copies are off"));
    let (status, stdout, stderr) = finish(setting.launcher().args(args), "");
    assert!(status.success() && stdout == "1\n" && !stderr.contains("warm"), "{stdout} {stderr}");
    assert!(!setting.0.join("run/pr-ython").exists());
}

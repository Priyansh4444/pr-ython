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

/// The outcome of a run without the addresses in its output, which differ between any two.
fn plain((status, stdout, stderr): (ExitStatus, String, String)) -> (ExitStatus, String, String) {
    let mut parts = stdout.split(" at 0x");
    let first = parts.next().unwrap().to_owned();
    let rest = parts.map(|part| part.trim_start_matches(|c: char| c.is_ascii_hexdigit()));
    (status, rest.fold(first, |text, part| text + " at " + part), stderr)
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
    "print(list(sys.__dict__), len(sys.path), sys.warnoptions, sys.flags)\n",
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
    // Imports that a copy has ready, however they are asked for, and modules that make others.
    "import importlib\nprint(importlib.import_module('json').dumps([1]), importlib._bootstrap.__name__)\n",
    "import importlib.util\nprint(importlib.util.find_spec('json'), importlib.util.find_spec('nothing_like_it'))\n",
    "import collections, xml.dom.minidom\nprint(collections.abc, xml.dom.minidom.parseString('<a b=\"c\"/>').toxml())\n",
    "import urllib.request\nprint(urllib.request, urllib.request.__spec__, urllib.__path__)\n",
    "try:\n    import nothing_like_it\nexcept ImportError as error:\n    print(repr(error), error.name)\n",
    "try: json\nexcept NameError as error: print(error)\nimport urllib\nprint(hasattr(urllib, 'request'))\n",
    "sys.path.insert(0, 'first')\nimport json, colorsys\nprint(json.VALUE, colorsys.VALUE)\n",
    "import warnings\nprint(warnings.filters)\nwarnings.warn('careful')\n",
    "x = '\\('\nimport warnings\nprint(x, 1 is 1)\n",
    // What a script leaves for the interpreter's end to do.
    "file = open('left', 'w')\nfile.write('unwritten')\nimport atexit\natexit.register(lambda: print(len(open('left').read())))\n",
    "def steps():\n    try: yield 1\n    finally: print('closed')\nkept = steps()\nprint(next(kept))\n",
    "class Last:\n    def __init__(self): self.file = open('left', 'w')\nlast = Last()\nlast.file.write('x')\nprint(last.file.name)\n",
    "import threading, time\nthreading.Thread(target=lambda: (time.sleep(0.05), print('late'))).start()\n",
    "import tempfile, os\nkept = tempfile.TemporaryDirectory(dir='.')\nprint(os.path.isdir(kept.name))\n",
    "sys.stdout = open('left', 'w')\nprint('elsewhere')\n",
    "sys.stdout.close()\n",
    "import ctypes\nctypes.CDLL(None).puts(b'from C')\n",
    "import subprocess\nkept = subprocess.Popen(['sleep', '0'])\n",
    "c = sqlite3.connect('base.db')\nc.execute('create table if not exists t(a)')\nc.commit()\n\
     c.execute('insert into t values(1)')\nprint(c.execute('select count(*) from t').fetchall(), c.in_transaction)\n",
    "import zipfile\nkept = zipfile.ZipFile('left', 'w')\nkept.writestr('name', 'text', compresslevel=1)\n",
    "import subprocess\nkept = subprocess.Popen(['cat'], stdin=subprocess.PIPE, text=True)\nkept.stdin.write('to cat\\n')\n",
    "sys.exit(256 + 3)\n",
    "sys.exit([1])\n",
];

#[test]
fn warm_copies_behave_like_a_new_interpreter() {
    if confined() {
        return;
    }
    let setting = Setting::new("same");
    let work = setting.0.join("work");
    fs::write(work.join("helper.py"), "VALUE = 'from beside the script'\n").unwrap();
    fs::create_dir(work.join("first")).unwrap();
    for module in ["json", "colorsys"] {
        fs::write(work.join(format!("first/{module}.py")), "VALUE = 'from another directory'\n").unwrap();
    }
    let mut failures = String::new();
    for program in PROGRAMS {
        let code = format!("import sqlite3.dbapi2, sys\n{program}");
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
            let expected = plain(finish(setting.reference().args(args), input));
            let left = fs::read(work.join("left")).ok();
            let actual = plain(setting.warm(args, input));
            let same_file = left == fs::read(work.join("left")).ok();
            if actual != expected || !same_file {
                writeln!(failures, "{args:?} {code}\n     warm {actual:?} {same_file}\n expected {expected:?}")
                    .unwrap();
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
    let code = "import sqlite3.dbapi2, signal, sys, time, os\n\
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
    let args = ["-c", "import sqlite3.dbapi2, json\nprint(json.__file__[-12:])\n"];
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
    let code = "import random, sqlite3.dbapi2, tempfile, uuid, os\n\
                print(random.random(), tempfile.mktemp(), uuid.uuid4(), os.urandom(4), sep='\\n')\n";
    let args = ["-c", code];
    let ((_, first, _), (_, second, _)) = (setting.warm(&args, ""), setting.warm(&args, ""));
    assert_eq!(first.lines().count(), 4);
    assert!(first.lines().zip(second.lines()).all(|(one, other)| one != other), "{first}{second}");
}

/// Taking an interpreter apart takes longer than most scripts. No output shows whether a copy did.
#[test]
fn ordinary_scripts_leave_at_once() {
    if confined() {
        return;
    }
    let setting = Setting::new("leave");
    let version = setting.reference().args(["-c", "import sys; print(sys.version_info >= (3, 14))"]).output().unwrap();
    if version.stdout != b"True\n" {
        eprintln!("skipped: older versions keep no exit code where a copy could find it");
        return;
    }
    let programs = [
        ("import sqlite3.dbapi2\nkept = sqlite3.connect(':memory:')\nprint(kept.execute('select 1').fetchone())", true),
        ("import urllib.request\nurllib.request.urlopen('http://127.0.0.1:0/')", true),
        ("import sqlite3.dbapi2, subprocess, json, pathlib\nprint(subprocess.run(['true']))\n1 / 0", true),
        (
            "import sqlite3.dbapi2, asyncio, concurrent.futures\nasyncio.run(asyncio.sleep(0))\nraise SystemExit(3)",
            true,
        ),
        ("import sqlite3.dbapi2, subprocess\nkept = subprocess.Popen(['sleep', '0'])", true),
        ("import sqlite3.dbapi2, zipfile\nkept = zipfile.ZipFile('left.zip', 'w')", false),
        ("import sqlite3.dbapi2\nkept = open('left', 'w')\nkept.write('x')", false),
    ];
    for (program, at_once) in programs {
        setting.warm(&["-c", program], "");
        let (_, _, stderr) = finish(setting.launcher().args(["-c", program]), "");
        assert_eq!(!stderr.contains("taking the interpreter apart"), at_once, "{program}: {stderr}");
    }
}

/// Libraries that few machines have all of, but whose scripts gain the most.
#[test]
fn packages_behave_like_newly_imported_ones() {
    if confined() {
        return;
    }
    let setting = Setting::new("packages");
    let programs = [
        "import numpy\nprint(numpy.arange(9).sum(), numpy.random.default_rng(3).random(2), numpy.random.rand() < 1)",
        "import numpy as np\nnp.random.seed(5)\nprint(np.random.rand(3), (np.ones((90, 90)) @ np.ones((90, 90))).sum())",
        "import numpy\nnumpy.array([1]) / 0\nprint(numpy.__spec__.origin, numpy.linalg.det([[1, 2], [3, 4]]))",
        "from PIL import Image\nprint(Image.OPEN, Image.ID, Image.new('L', (3, 3), 7).resize((2, 2)).tobytes())",
        "from PIL import Image\nimport io\ndata = io.BytesIO()\nImage.new('RGB', (30, 20)).save(data, 'PNG')\n\
         print(len(data.getvalue()), Image.open(data), Image.ID)\nImage.init()\nprint(Image.ID, sorted(Image.EXTENSION))",
        "from PIL import MpoImagePlugin, Image\nprint(Image.ID, Image.SAVE)\nImage.open('missing.png')",
    ];
    let mut failures = String::new();
    for program in programs {
        let args = ["-c", program];
        let expected = finish(setting.reference().args(args), "");
        if expected.2.contains("ModuleNotFoundError") {
            eprintln!("skipped: {}", expected.2);
            continue;
        }
        let (actual, expected) = (plain(setting.warm(&args, "")), plain(expected));
        if actual != expected {
            writeln!(failures, "{program}\n     warm {actual:?}\n expected {expected:?}").unwrap();
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

#[test]
fn it_is_off_by_default_and_can_be_turned_off() {
    let setting = Setting::new("switch");
    let args = ["-c", "import sqlite3.dbapi2\nprint(1)\n"];
    let off = setting.command(BIN).args(["--warm", "off"]).output().unwrap();
    assert!(String::from_utf8(off.stdout).unwrap().starts_with("warm copies are off"));
    let (status, stdout, stderr) = finish(setting.launcher().args(args), "");
    assert!(status.success() && stdout == "1\n" && !stderr.contains("warm"), "{stdout} {stderr}");
    assert!(!setting.0.join("run/pr-ython").exists());
}

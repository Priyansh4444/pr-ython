//! The programs of `spec/Handoff.tla`, run by pr-ython and by `CPython`.

use std::fs::{self, File};
use std::path::Path;

use crate::common::{BIN, Fixture, clean_command, forked_to, run_with_input};

/// The model's operations for the statement with this number: more output than `CPython` buffers,
/// an effect that fails where it was done before, and one that changes nothing.
const NATIVE: [fn(usize) -> String; 3] = [
    |at| format!("print('{at}' * 20000)"),
    |at| format!("os.mkdir('made{at}')"),
    |at| format!("os.mkdir('missing/{at}')"),
];
/// What only `CPython` can run, and what the model calls an effect.
const ALIEN: &str = "table = {}; table *= 'a'";
const EFFECT: &str = "os.mkdir('made";

/// Each program of up to `length` operations whose errors it catches or not. Nothing follows
/// an alien one, which ends pr-ython's part of the run, and the longest all end with one.
fn programs(length: usize) -> Vec<String> {
    let mut all = vec!["import os\n".to_owned()];
    let mut from = 0;
    for at in 1..=length {
        let to = all.len();
        for before in from..to {
            for operation in NATIVE.iter().map(|operation| operation(at)).chain([ALIEN.to_owned()]) {
                if !all[before].contains(ALIEN) && (at < length || operation == ALIEN) {
                    all.push(format!("{}{operation}\n", all[before]));
                    all.push(format!("{}try: {operation}\nexcept Exception: pass\n", all[before]));
                }
            }
        }
        from = to;
    }
    all
}

/// The names in a directory, except of the file for stdout.
fn made(directory: &Path) -> Vec<String> {
    let entries = fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let mut names: Vec<_> = entries.filter(|name| name != "stdout").collect();
    names.sort();
    names
}

/// Most tests take the answers of a fork for those of an interpreter.
#[test]
fn a_fork_of_cpython_answers_like_a_new_interpreter() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("prog.py"), "import sys\ndef f(x):\n    return 1 / x\nprint(sys.argv)\nf(0)\n").unwrap();
    for args in [
        ["-c", "import sys; print(sys.argv, sys.stdin.read()); sys.exit(3)", "a"].as_slice(),
        &["-c", "print('out')\nraise ValueError('text')"],
        &["-c", "x = (1,"],
        &["prog.py", "b"],
        &["-", "c"],
    ] {
        let mut command = clean_command("python3");
        command.args(args).current_dir(&fixture.0);
        let input = b"import json\nprint(__name__)\njson.loads('?')\n";
        assert_eq!(forked_to(&command, input, Path::new("")), run_with_input(&mut command, input), "{args:?}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn no_handoff_repeats_or_loses_an_effect() {
    for program in programs(3) {
        for refuses in [false, true] {
            let (direct, through) = (Fixture::new(), Fixture::new());
            let [expected_to, actual_to] =
                [&direct, &through].map(|fixture| if refuses { "/dev/full".into() } else { fixture.0.join("stdout") });
            let mut command = clean_command("python3");
            let expected = forked_to(command.args(["-c", &program]).current_dir(&direct.0), b"", &expected_to);
            let mut command = clean_command(BIN);
            command.args(["--as", "python3", "-c", &program]).current_dir(&through.0);
            let actual = command.stdout(File::create(&actual_to).unwrap()).output().unwrap();
            let label = format!("{program}refuses: {refuses}\n{actual:?}\n{expected:?}");
            assert_eq!(made(&through.0), made(&direct.0), "{label}");
            if !refuses {
                assert!(fs::read(actual_to).unwrap() == fs::read(expected_to).unwrap(), "{label}");
            }
            if actual.stderr.starts_with(b"pr-ython: cannot continue") {
                assert!(program.contains(EFFECT) && program.contains(ALIEN), "{label}");
            } else {
                assert_eq!((actual.status, actual.stderr), (expected.status, expected.stderr), "{label}");
            }
        }
    }
}

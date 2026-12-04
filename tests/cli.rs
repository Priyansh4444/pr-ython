use std::env;
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let number = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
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

fn clean_command(program: impl AsRef<Path>) -> Command {
    let mut command = Command::new(program.as_ref());
    for (name, _) in env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"PYTHON")
            || matches!(
                name.to_str(),
                Some(
                    "PR_YTHON_DISABLE"
                        | "PR_YTHON_EXPLAIN"
                        | "PR_YTHON_CPYTHON"
                        | "FASTPYTHON_DISABLE"
                        | "VIRTUAL_ENV"
                        | "CONDA_PREFIX"
                        | "BASH_ENV"
                )
            )
        {
            command.env_remove(name);
        }
    }
    command
}

fn run_with_input(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn assert_same(direct: Output, shim: Output) {
    assert_eq!(shim.status, direct.status);
    assert_eq!(shim.stdout, direct.stdout);
    assert_eq!(shim.stderr, direct.stderr);
}

#[test]
fn literal_subset_matches_cpython() {
    for code in [
        "",
        "print()",
        "print('')\nprint('hello')\nprint(\"double quotes\")",
        "print(0)\nprint(-999999999999999999)",
        "print(False)\nprint(True)\nprint(None)",
        "print(\t'inner spacing'\t)\t\n",
        "print('opposite \"quote\"')",
    ] {
        assert_same(
            clean_command("python").args(["-c", code]).output().unwrap(),
            clean_command(BIN).args(["-c", code]).output().unwrap(),
        );
    }
    // With no fallback available, success demonstrates this code took the native route.
    let fixture = Fixture::new();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", "print('native')"])
        .output()
        .unwrap();
    assert!(native.status.success());
    assert_eq!(native.stdout, b"native\n");
}

#[test]
fn unsupported_programs_keep_cpython_errors_and_streams() {
    for code in [
        "print('once')\nimport json\nprint(json.dumps([1, 2]))",
        "print('never')\nprint(00_9)",
        "print(\"hello\\nworld\")",
        "print('héllo')",
        "print(1, 2, sep=':')",
        "print(2 + 3)",
        "raise RuntimeError('show the original traceback')",
    ] {
        assert_same(
            clean_command("python").args(["-c", code]).output().unwrap(),
            clean_command(BIN).args(["-c", code]).output().unwrap(),
        );
    }
    for (args, input) in [
        (&["-"][..], b"import sys\nprint(sys.argv[0])\n".as_slice()),
        (&["-m", "json.tool"][..], b"{\"items\":[2,3]}\n".as_slice()),
    ] {
        assert_same(
            run_with_input(clean_command("python").args(args), input),
            run_with_input(clean_command(BIN).args(args), input),
        );
    }
}

#[test]
fn fallback_preserves_argv_exit_status_and_signal() {
    let fixture = Fixture::new();
    let script = fixture.0.join("name with spaces.py");
    fs::write(
        &script,
        "import sys\nprint(sys.argv[1:])\nraise SystemExit(23)\n",
    )
    .unwrap();
    let actual = clean_command(BIN)
        .arg(script)
        .args(["two words", "--flag"])
        .output()
        .unwrap();
    assert_eq!(actual.status.code(), Some(23));
    assert_eq!(actual.stdout, b"['two words', '--flag']\n");
    let signal = clean_command(BIN)
        .args(["-c", "import os; os.kill(os.getpid(), 15)"])
        .output()
        .unwrap();
    assert_eq!(signal.status.signal(), Some(15));
}

#[test]
fn path_and_handoff_skip_the_shim_and_keep_the_traceback() {
    let fixture = Fixture::new();
    let shim = fixture.0.join("python");
    symlink(BIN, &shim).unwrap();
    let path = env::join_paths(
        std::iter::once(fixture.0.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let resolved = clean_command(&shim)
        .env("PATH", &path)
        .arg("--cpython-path")
        .output()
        .unwrap();
    assert!(resolved.status.success(), "{:?}", resolved.stderr);
    assert!(resolved.stderr.is_empty());
    let discovered = String::from_utf8(resolved.stdout).unwrap();
    let interpreter = Path::new(discovered.trim_end_matches('\n'));
    assert!(interpreter.is_absolute());
    assert_ne!(interpreter, shim);

    let code = "raise ValueError('original error')";
    let expected = clean_command(interpreter)
        .args(["-c", code])
        .output()
        .unwrap();
    let explained = clean_command(&shim)
        .env("PATH", path)
        .env("PR_YTHON_EXPLAIN", "1")
        .args(["-c", code])
        .output()
        .unwrap();
    assert_eq!(explained.status, expected.status);
    assert_eq!(explained.stdout, expected.stdout);
    assert!(explained.stderr.ends_with(&expected.stderr));
    let stderr = String::from_utf8(explained.stderr).unwrap();
    assert!(stderr.contains(discovered.trim_end_matches('\n')));
    assert!(stderr.contains("with the original arguments and input"));
}

#[test]
fn missing_interpreter_has_actionable_codes() {
    let fixture = Fixture::new();
    let pr = || {
        let mut command = clean_command(BIN);
        command.env("PATH", &fixture.0);
        command
    };
    let missing = pr().args(["-c", "import unittest"]).output().unwrap();
    assert_eq!(missing.status.code(), Some(127));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("error[PRY001]"));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("help:"));
    let lookup = pr().arg("--cpython-path").output().unwrap();
    assert!(!lookup.status.success());
    assert!(lookup.stdout.is_empty());
    assert!(String::from_utf8_lossy(&lookup.stderr).contains("error[PRY002]"));
}

#[test]
fn copied_shims_continue_forward_and_the_path_query_skips_identical_copies() {
    let fixture = Fixture::new();
    let paths = ["a", "b", "c"].map(|name| fixture.0.join(name));
    for path in &paths {
        fs::create_dir(path).unwrap();
    }
    let [a, b, c] = paths.each_ref().map(|path| path.join("python"));
    fs::copy(BIN, &a).unwrap();
    fs::copy(BIN, &b).unwrap();
    fs::hard_link(&a, &c).unwrap();
    let path = env::join_paths(
        paths
            .iter()
            .chain(paths[..1].iter())
            .cloned()
            .chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let resolved = clean_command(&a)
        .env("PATH", &path)
        .arg("--cpython-path")
        .output()
        .unwrap();
    assert!(resolved.status.success());
    let resolved = String::from_utf8(resolved.stdout).unwrap();
    assert!(!Path::new(resolved.trim_end_matches('\n')).starts_with(&fixture.0));
    let fallback = clean_command("timeout")
        .arg("5s")
        .arg(a)
        .env("PATH", path)
        .args(["-c", "import sys; print(sys.version_info.major)"])
        .output()
        .unwrap();
    assert!(fallback.status.success(), "{fallback:?}");
    assert_eq!(fallback.stdout, b"3\n");
}

#[test]
fn explicit_interpreter_binding_returns_the_selected_path() {
    let direct = clean_command("python")
        .args(["-c", "import sys; print(sys.executable)"])
        .output()
        .unwrap();
    assert!(direct.status.success());
    let python = String::from_utf8(direct.stdout).unwrap();
    let python = python.trim_end_matches('\n');
    let lookup = clean_command(BIN)
        .env("PR_YTHON_CPYTHON", python)
        .arg("--cpython-path")
        .output()
        .unwrap();
    assert!(lookup.status.success());
    assert_eq!(lookup.stdout, format!("{python}\n").as_bytes());
    let invalid = clean_command(BIN)
        .env("PR_YTHON_CPYTHON", BIN)
        .args(["-c", "import json"])
        .output()
        .unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("separate interpreter"));
}

#[test]
fn path_selected_virtualenv_runs_its_startup_hooks() {
    let fixture = Fixture::new();
    let venv = fixture.0.join("env");
    let created = clean_command("python")
        .args(["-m", "venv", "--without-pip"])
        .arg(&venv)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let interpreter = venv.join("bin/python");
    let purelib = clean_command(&interpreter)
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('purelib'))",
        ])
        .output()
        .unwrap();
    let purelib = String::from_utf8(purelib.stdout).unwrap();
    fs::write(
        Path::new(purelib.trim_end_matches('\n')).join("sitecustomize.py"),
        "print('startup hook')\n",
    )
    .unwrap();
    let path = env::join_paths(
        std::iter::once(venv.join("bin")).chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let result = clean_command(BIN)
        .env("PATH", path)
        .args(["-c", "print('script')"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(result.stdout, b"startup hook\nscript\n");
}

#[test]
fn bash_alias_routes_both_native_and_file_modes() {
    let path = env::join_paths(
        std::iter::once(Path::new(BIN).parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("shell/pr-ython.bash");
    let output = run_with_input(
        clean_command("bash")
            .env("PATH", path)
            .args([
                "--noprofile",
                "--norc",
                "-O",
                "expand_aliases",
                "-c",
                "source \"$1\"\npython -c \"print('native')\"\npython -",
                "pr-ython-test",
            ])
            .arg(source),
        b"import json\nprint(json.dumps([1, 2]))\n",
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"native\n[1, 2]\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn native_files_match_python_bytes_and_batch_order() {
    let fixture = Fixture::new();
    let path = fixture.0.join("blob");
    fs::write(&path, b"\0aaa\xff\r\nz").unwrap();
    let expected = clean_command("python")
        .args(["-c", "import sys; from pathlib import Path; p=Path(sys.argv[1]); b=p.read_bytes(); sys.stdout.buffer.write(f'{p.stat().st_size}\\n{b.count(b\"a\")}\\n'.encode()+b.replace(b'aa', b'x')+b)"])
        .arg(&path).output().unwrap();
    let actual = clean_command(BIN)
        .args(["--files", "size"])
        .arg(&path)
        .arg("count")
        .arg(&path)
        .arg("a")
        .arg("replace")
        .arg(&path)
        .args(["aa", "x"])
        .arg("cat")
        .arg(&path)
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert_same(expected, actual);
}

#[test]
fn malformed_file_plan_is_rejected_before_io() {
    let help = clean_command(BIN)
        .args(["--files", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(help.stdout.starts_with(b"Usage: pr-ython --files "));
    let fixture = Fixture::new();
    let missing = fixture.0.join("missing");
    let invalid = clean_command(BIN)
        .args(["--files", "cat"])
        .arg(&missing)
        .arg("trailing")
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("error[PRY004]"));
    let io_error = clean_command(BIN)
        .args(["--files", "cat"])
        .arg(&missing)
        .output()
        .unwrap();
    assert_eq!(io_error.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&io_error.stderr).contains("error[PRY005]"));
}

#[test]
fn single_byte_replacement_handles_non_utf8_and_identity() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fixture = Fixture::new();
    let path = fixture.0.join("bytes");
    for data in [b"".as_slice(), b"none\0", b"\xff\xff\0x\xff"] {
        fs::write(&path, data).unwrap();
        for to in [0x80, 0xff] {
            let result = clean_command(BIN)
                .args(["--files", "replace"])
                .arg(&path)
                .args([OsString::from_vec(vec![0xff]), OsString::from_vec(vec![to])])
                .output()
                .unwrap();
            let expected: Vec<_> = data
                .iter()
                .map(|&byte| if byte == 0xff { to } else { byte })
                .collect();
            assert!(result.status.success(), "{result:?}");
            assert_eq!(result.stdout, expected);
        }
    }
}

#[test]
fn checked_integer_programs_match_cpython() {
    let fixture = Fixture::new();
    let mut code =
        "print(6 * (7 + 2))\nprint(20 - 5 - 3)\nprint(-2 * -3)\nprint(5--3)\n".to_owned();
    for a in -8..=8 {
        for b in [-7, -3, 2, 5] {
            code.push_str(&format!("print({a}//{b})\nprint({a}%{b})\n"));
        }
    }
    let direct = clean_command("python")
        .args(["-c", &code])
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", &code])
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(direct, native);
}

#[test]
fn integer_fallback_preserves_bigints_and_tracebacks() {
    for code in [
        "print(9223372036854775807 + 1)",
        "print(2 ** 128)",
        "print(10 / 4)",
        "print('before')\nprint(2 // 0)",
        "print(1 + 02)",
    ] {
        assert_same(
            clean_command("python").args(["-c", code]).output().unwrap(),
            clean_command(BIN).args(["-c", code]).output().unwrap(),
        );
    }
}

#[test]
fn range_reduction_matches_cpython_without_an_interpreter() {
    let fixture = Fixture::new();
    let mut code = String::new();
    for start in [-12, -1, 0, 5] {
        for stop in [-7, 0, 16] {
            for step in [-5, -1, 1, 3] {
                code.push_str(&format!("print(sum(range({start}, {stop}, {step})))\n"));
            }
        }
    }
    code.push_str("print(sum(range(9)))\nprint(2 * sum(range(-11, 27, 3)))\n");
    let expected = clean_command("python")
        .args(["-c", &code])
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", &code])
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(expected, native);

    let bad = "print('first')\nprint(sum(range(1, 2, 0)))";
    assert_same(
        clean_command("python").args(["-c", bad]).output().unwrap(),
        clean_command(BIN).args(["-c", bad]).output().unwrap(),
    );
}

#[test]
fn histogram_matches_cpython_for_binary_and_empty_files() {
    let fixture = Fixture::new();
    let file = fixture.0.join("bytes");
    let data = (0..70_001).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    for bytes in [data.as_slice(), &[]] {
        fs::write(&file, bytes).unwrap();
        let expected = clean_command("python")
            .args(["-c", "import sys; from collections import Counter; h = Counter(open(sys.argv[1], 'rb').read()); print(','.join(str(h[i]) for i in range(256)))"])
            .arg(&file).output().unwrap();
        let native = clean_command(BIN)
            .args(["--files", "histogram"])
            .arg(&file)
            .output()
            .unwrap();
        assert!(expected.status.success());
        assert_same(expected, native);
    }
}

#[test]
fn python_file_runs_compiled_instructions_without_cpython() {
    let fixture = Fixture::new();
    let path = fixture.0.join("arithmetic.py");
    fs::write(
        &path,
        "base = 104\nextra = 8\nbase = base + extra\nprint(base * 3)\n",
    )
    .unwrap();
    let expected = clean_command("python").arg(&path).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    for arguments in [
        vec![path.as_path()],
        vec![Path::new("--native"), path.as_path()],
    ] {
        let native = clean_command(BIN)
            .env("PATH", &fixture.0)
            .args(arguments)
            .output()
            .unwrap();
        assert_same(expected.clone(), native);
    }
}

#[test]
fn unsupported_file_uses_original_cpython_or_native_diagnostic() {
    let fixture = Fixture::new();
    let path = fixture.0.join("fallback.py");
    fs::write(&path, "n = 10\nprint(n)\nraise ValueError('original')\n").unwrap();
    assert_same(
        clean_command("python").arg(&path).output().unwrap(),
        clean_command(BIN).arg(&path).output().unwrap(),
    );
    let strict = clean_command(BIN)
        .arg("--native")
        .arg(&path)
        .output()
        .unwrap();
    assert!(!strict.status.success());
    assert!(strict.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&strict.stderr);
    assert!(stderr.contains("error[PRY006]"), "{stderr}");
    assert!(stderr.contains("--cpython-path"), "{stderr}");
}

#[test]
fn python_json_file_runs_without_cpython_and_matches_serialization() {
    let fixture = Fixture::new();
    let input = fixture.0.join("sample.json");
    fs::write(
        &input,
        r#"{"meta":{"z":1,"a":"café 🚀","z":9,"truth":true,"nil":null},"items":[17,42]}"#,
    )
    .unwrap();
    let script = fixture.0.join("json_work.py");
    fs::write(&script, "import json\nimport sys\nfrom pathlib import Path\ndata = json.loads(Path(sys.argv[1]).read_text(encoding='utf-8'))\nprint(data['items'][1])\nprint(len(data['meta']['a']))\nprint(data['meta']['truth'])\nprint(json.dumps(data['meta']))\n").unwrap();
    let expected = clean_command("python")
        .arg(&script)
        .arg(&input)
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    let native = clean_command(BIN)
        .arg("--native")
        .arg(&script)
        .arg(&input)
        .env("PATH", &fixture.0)
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(expected.clone(), native);
    let automatic = clean_command(BIN)
        .arg(&script)
        .arg(&input)
        .env("PATH", &fixture.0)
        .output()
        .unwrap();
    assert_same(expected, automatic);
}

#[test]
fn json_floats_and_local_import_shadowing_match_cpython() {
    let fixture = Fixture::new();
    let input = fixture.0.join("sample.json");
    fs::write(&input, r#"{"flag":true,"value":1.25}"#).unwrap();
    let script = fixture.0.join("json_work.py");
    fs::write(&script, "import json\nimport sys\nfrom pathlib import Path\ndata = json.loads(Path(sys.argv[1]).read_text())\nprint(data['flag'])\nprint(json.dumps(data['value']))\n").unwrap();
    let run = |program: &str| {
        clean_command(program)
            .arg(&script)
            .arg(&input)
            .output()
            .unwrap()
    };
    assert_same(run("python"), run(BIN));
    fs::write(fixture.0.join("json.py"), "def loads(_):\n    return {'flag': 'local import', 'value': 7}\ndef dumps(value):\n    return str(value)\n").unwrap();
    let expected = run("python");
    assert!(expected.status.success());
    assert_eq!(expected.stdout, b"local import\n7\n");
    assert_same(expected, run(BIN));
}

#[test]
fn python3_alias_and_path_shim_choose_python3_for_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let earlier = fixture.0.join("earlier");
    let later = fixture.0.join("later");
    fs::create_dir(&earlier).unwrap();
    fs::create_dir(&later).unwrap();
    for (path, text) in [
        (earlier.join("python"), "wrong"),
        (later.join("python3"), "python3 fallback"),
    ] {
        fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{text}'\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let shim = earlier.join("python3");
    symlink(BIN, &shim).unwrap();
    let bin_dir = Path::new(BIN).parent().unwrap();
    let path = env::join_paths([&earlier, &later, bin_dir]).unwrap();
    let selected = clean_command(&shim)
        .env("PATH", &path)
        .args(["-c", "import unittest"])
        .output()
        .unwrap();
    assert!(selected.status.success(), "{selected:?}");
    assert_eq!(selected.stdout, b"python3 fallback\n");

    let alias = Path::new(env!("CARGO_MANIFEST_DIR")).join("shell/pr-ython.bash");
    let output = clean_command("/bin/bash")
        .env("PATH", path)
        .args(["--noprofile", "--norc", "-O", "expand_aliases", "-c",
               "source \"$1\"\npython3 -c 'import json; print(json.dumps([3]))'\npython3 -c 'import unittest'\npython3 --cpython-path",
               "pr-ython-test"])
        .arg(alias).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        output.stdout,
        format!(
            "[3]\npython3 fallback\n{}\n",
            later.join("python3").display()
        )
        .as_bytes()
    );
}

#[test]
fn side_effects_run_natively_by_default_and_delegate_on_request() {
    let fixture = Fixture::new();
    let destination = fixture.0.join("output");
    let code = "import subprocess, sys\nwith open(sys.argv[1], 'a') as f:\n    f.write('once')\nr = subprocess.run(['/bin/echo', 'child'], capture_output=True, text=True)\nprint(r.returncode, r.stdout.strip())\nprint('done')\n";
    // No CPython on PATH: the write and the subprocess must run natively, once.
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", code])
        .arg(&destination)
        .output()
        .unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, b"0 child\ndone\n");
    assert_eq!(fs::read(&destination).unwrap(), b"once");
    let delegated = clean_command(BIN)
        .env("PR_YTHON_EFFECTS", "cpython")
        .env("PR_YTHON_EXPLAIN", "1")
        .args(["-c", code])
        .arg(&destination)
        .output()
        .unwrap();
    assert!(delegated.status.success(), "{delegated:?}");
    assert_eq!(delegated.stdout, b"0 child\ndone\n");
    assert!(String::from_utf8_lossy(&delegated.stderr).contains("PR_YTHON_EFFECTS"));
    assert_eq!(fs::read(destination).unwrap(), b"onceonce");
}

#[test]
fn stdin_source_preserves_pipe_in_automatic_mode_and_works_natively_on_request() {
    let expected = run_with_input(
        clean_command("python3").arg("-"),
        b"import stat, os\nprint(stat.S_ISFIFO(os.fstat(0).st_mode))\n",
    );
    let automatic = run_with_input(
        clean_command(BIN).args(["--as", "python3", "-"]),
        b"import stat, os\nprint(stat.S_ISFIFO(os.fstat(0).st_mode))\n",
    );
    assert!(expected.status.success(), "{expected:?}");
    assert_same(expected, automatic);
    let fixture = Fixture::new();
    let native = run_with_input(
        clean_command(BIN)
            .env("PATH", &fixture.0)
            .args(["--native", "-"]),
        b"import json\nprint(json.dumps({'items': [1, 2]}))\n",
    );
    assert!(native.status.success(), "{native:?}");
    assert_eq!(native.stdout, b"{\"items\": [1, 2]}\n");
}

#[test]
fn native_json_reports_unicode_positions_and_decodes_mixed_escapes() {
    let fixture = Fixture::new();
    let code = r#"import json
print(json.dumps(json.loads(r'["café 🚀", "x\n\u263a", "\ud83d\ude80"]')))
try:
    json.loads('["café 🚀" x]')
except json.JSONDecodeError as error:
    print(error.pos, error.lineno, error.colno, error.msg)
"#;
    let expected = clean_command("python3")
        .args(["-c", code])
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", code])
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(expected, native);
}

#[test]
fn invalid_json_extra_positional_arguments_delegate_to_cpython() {
    let code = "import json; print(json.loads('1', 2))";
    assert_same(
        clean_command("python3")
            .args(["-c", code])
            .output()
            .unwrap(),
        clean_command(BIN)
            .args(["--as", "python3", "-c", code])
            .output()
            .unwrap(),
    );
}

#[test]
fn native_json_regex_and_comprehension_match_cpython() {
    let fixture = Fixture::new();
    let code = r#"import json
import re
from statistics import mean
def summaries(records):
    selected = [row["ms"] for row in records if re.fullmatch(r"x\d+", row["name"])]
    return {"count": len(selected), "mean": mean(selected)}
rows = json.loads('[{"name":"x1","ms":4},{"name":"y2","ms":5},{"name":"x3","ms":10}]')
print(json.dumps(summaries(rows)))
"#;
    let expected = clean_command("python3")
        .args(["-c", code])
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", code])
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(expected, native);
}

#[test]
fn automatic_exit_flushes_output_and_strict_exit_drops_buffered_files() {
    let fixture = Fixture::new();
    let output = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args([
            "-c",
            "import sys\nprint('stdout', end='')\nprint('stderr', file=sys.stderr)\nsys.exit(27)",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(27), "{output:?}");
    assert_eq!(output.stdout, b"stdout");
    assert_eq!(output.stderr, b"stderr\n");

    let file = fixture.0.join("buffered");
    let strict = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args([
            "--native",
            "-c",
            "import sys\nf = open(sys.argv[1], 'w')\nf.write('buffered')",
        ])
        .arg(&file)
        .output()
        .unwrap();
    assert!(strict.status.success(), "{strict:?}");
    assert_eq!(fs::read(file).unwrap(), b"buffered");
}

#[test]
fn file_text_decoding_matches_cpython_with_invalid_bytes_and_newlines() {
    let fixture = Fixture::new();
    let file = fixture.0.join("mixed-encoding.txt");
    fs::write(&file, b"a\xef\xbf\xbd\xffb\r\nc\rd\n").unwrap();
    let code = r#"import json
import sys
from pathlib import Path
path = Path(sys.argv[1])
print(json.dumps(path.read_text(encoding='utf-8', errors='ignore')))
with open(path, encoding='utf-8', errors='replace', newline='') as stream:
    print(json.dumps(stream.read()))
"#;
    let expected = clean_command("python3")
        .args(["-c", code])
        .arg(&file)
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", code])
        .arg(&file)
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(expected, native);
}

#[test]
fn json_projection_uses_newest_key_and_checks_the_entire_document() {
    let fixture = Fixture::new();
    let input = fixture.0.join("projection.json");
    let code = r#"from json import load, dumps
import sys
document = load(open(sys.argv[1], encoding='utf-8'))
print(document['info']['label'])
print(len(document['rows']))
print(dumps(document['rows'][0]))
"#;
    // The unobserved lone surrogate is accepted by CPython, while the general
    // native JSON decoder must decline it. This checks actual projection routing.
    fs::write(
        &input,
        r#"{"info":{"label":"old"},"info":{"label":"new"},"rows":[{"a":1},{"a":2}],"unused":"\ud800"}"#,
    ).unwrap();
    let expected = clean_command("python3")
        .args(["-c", code])
        .arg(&input)
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", code])
        .arg(&input)
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(expected, native);

    fs::write(
        &input,
        r#"{"info":{"label":"new"},"rows":[{"a":1}],"unused":[1,]}"#,
    )
    .unwrap();
    let expected = clean_command("python3")
        .args(["-c", code])
        .arg(&input)
        .output()
        .unwrap();
    let fallback = clean_command(BIN)
        .args(["--as", "python3", "-c", code])
        .arg(&input)
        .output()
        .unwrap();
    assert!(!expected.status.success());
    assert!(fallback.stdout.is_empty());
    assert_same(expected, fallback);
}

#[test]
fn json_reductions_combine_array_and_record_requests() {
    let fixture = Fixture::new();
    let input = fixture.0.join("reductions.json");
    fs::write(
        &input,
        r#"{"values":[-3,6,2],"rows":[{"ms":"replaced","\u006ds":7},{"ms":-4,"id":2}],"checks":[false,true,3],"ignored":"\ud800"}"#,
    )
    .unwrap();
    let code = r#"import json
import sys
data = json.load(open(sys.argv[1], encoding='utf-8'))
print(len(data['rows']))
print(sum(data['values']))
print(max(value for value in data['values']))
print(min(data['values']))
print(sum(data['checks']))
print(data['rows'][0]['ms'])
print(sum(row['ms'] for row in data['rows']))
print(min(row['ms'] for row in data['rows']))
print(max(row['ms'] for row in data['rows']))
"#;
    let expected = clean_command("python3")
        .args(["-c", code])
        .arg(&input)
        .output()
        .unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", code])
        .arg(&input)
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert_same(expected, native);
}

#[test]
fn json_reductions_defer_to_normal_execution_for_other_data() {
    let fixture = Fixture::new();
    let input = fixture.0.join("reductions.json");
    let code = r#"import json
import sys
data = json.load(open(sys.argv[1], encoding='utf-8'))
print(len(data['rows']))
print(sum(row['v'] for row in data['rows']))
print(min(row['v'] for row in data['rows']))
"#;
    for source in [
        r#"{"rows":[{"v":true},{"v":2}]}"#,
        r#"{"rows":[{"v":7,"v":2.5},{"v":-1}]}"#,
        r#"{"rows":[{"v":9223372036854775807},{"v":2}]}"#,
        r#"{"rows":[{"v":9223372036854775808},{"v":-1}]}"#,
        r#"{"rows":[]}"#,
        r#"{"rows":[{"missing":3}]}"#,
        r#"{"rows":[{"v":1}],"ignored":[1,]}"#,
    ] {
        fs::write(&input, source).unwrap();
        let expected = clean_command("python3")
            .args(["-c", code])
            .arg(&input)
            .output()
            .unwrap();
        let actual = clean_command(BIN)
            .args(["--as", "python3", "-c", code])
            .arg(&input)
            .output()
            .unwrap();
        assert_same(expected, actual);
    }
}

#[test]
fn native_range_reductions_match_cpython_at_integer_limits() {
    let fixture = Fixture::new();
    let code = r#"for start in range(-4, 5):
    for stop in range(-4, 5):
        for step in (-4, -2, -1, 1, 2, 4):
            r = range(start, stop, step)
            print(sum(r, 5), min(r, default=None), max(r, key=None, default=None), any(r), all(r))
limit = 9223372036854775807
r = range(-limit, limit)
print(r[-1], r[0], limit - 1 in r)
try:
    print(len(r))
except OverflowError as error:
    print(str(error))
r = range(-limit, limit, 4611686018427387904)
print(list(r), sum(r), min(r), max(r), r[-1], r[1:-1])
r = range(limit, -limit - 1, -limit - 1)
print(list(r), sum(r), min(r), max(r), any(r), all(r), -1 in r)
"#;
    let expected = clean_command("python3").args(["-c", code]).output().unwrap();
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", code])
        .output()
        .unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    assert_same(expected, native);

    // CPython would have to walk this range to compute either extremum.
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args([
            "--native", "-c",
            "r = range(-9223372036854775807, 9223372036854775807)\nprint(min(r), max(r), all(r))",
        ])
        .output()
        .unwrap();
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    assert_eq!(native.stdout, b"-9223372036854775807 9223372036854775806 False\n");
}

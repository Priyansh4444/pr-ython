use std::env;
use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

use crate::common::{BIN, Fixture, Run, clean_command, reference, reference_path, run_with_input};
#[path = "../../src/startup/scalar.rs"]
mod scalar;

fn assert_same(direct: &Output, shim: &Output) {
    assert_eq!(shim.status, direct.status);
    assert_eq!(shim.stdout, direct.stdout);
    assert_eq!(shim.stderr, direct.stderr);
}

#[test]
fn scalar_programs_match_cpython_through_both_aliases() {
    let fixture = Fixture::new();
    let path = env::join_paths(std::iter::once(fixture.0.clone()).chain(env::split_paths(&reference_path()))).unwrap();
    let aliases = ["python", "python3"].map(|name| {
        let alias = fixture.0.join(name);
        symlink(BIN, &alias).unwrap();
        alias
    });
    let mut programs = vec![
        "print('one', True, False, None, 0, -0,)\nprint()".to_owned(),
        "title = 'result'; x = 40; x = x + 2; print(title, x)".to_owned(),
        "a=-9223372036854775807-1; print(a, a+1)".to_owned(),
        "print('first');\nprint(\"it's me\")\n".to_owned(),
    ];
    for x in [-32, -1, 0, 1, 59] {
        for y in [-21, 0, 14] {
            programs.push(format!("x={x}; y={y}; print(x-y*3, (x-y)*3, -x*-y, x-y-2, x--y)"));
        }
    }
    let mut buffer = [0; 2048];
    for code in programs {
        let expected = clean_command("python3").args(["-c", &code]).output().unwrap();
        assert!(expected.status.success());
        let n = scalar::render(code.as_bytes(), &mut buffer).unwrap();
        assert_eq!(&buffer[..n], expected.stdout, "{code}");
        for alias in &aliases {
            let actual = clean_command(alias).env("PATH", &path).args(["-c", &code]).output().unwrap();
            assert_same(&expected, &actual);
        }
    }
}

#[test]
fn scalar_misses_discard_partial_output_and_preserve_errors() {
    let fixture = Fixture::new();
    let alias = fixture.0.join("python3");
    symlink(BIN, &alias).unwrap();
    let path = env::join_paths(std::iter::once(fixture.0.clone()).chain(env::split_paths(&reference_path()))).unwrap();
    for code in [
        "print('once'); print('ß'.upper())",
        "print('once'); print(9223372036854775807 + 1)",
        "print('once'); print(1 / 0)",
        "print('once'); import json; print(json.loads('[3]'))",
        "print('once'); print(0123)",
        "print('once'); print(1,,2)",
        "print('once'); print = 3; print(1)",
        "print('once'); __debug__ = 0",
        "print('once'); while = 1",
        "print('once'); print('unclosed)",
        "print('once'); print(1);; print(3)",
        "print('once');\n  print('indented')",
        "print('once'); print('a\\nb')",
    ] {
        assert!(scalar::render(code.as_bytes(), &mut [0; 2048]).is_none(), "{code}");
        let expected = clean_command("python3").args(["-c", code]).output().unwrap();
        let actual = clean_command(&alias).env("PATH", &path).args(["-c", code]).output().unwrap();
        assert_same(&expected, &actual);
    }
    assert!(scalar::render(b"print(123)", &mut [0; 3]).is_none());
    assert!(scalar::render(b"print(-------------------------1)", &mut [0; 64]).is_none());
    assert!(scalar::render(b"a=1;b=2;c=3;d=4;e=5;f=6;g=7;h=8;i=9", &mut [0; 64]).is_none());
}

#[test]
fn scalar_launch_handles_broken_stdout_like_the_full_runtime() {
    let fixture = Fixture::new();
    let alias = fixture.0.join("python3");
    symlink(BIN, &alias).unwrap();
    let path = env::join_paths(std::iter::once(fixture.0.clone()).chain(env::split_paths(&reference_path()))).unwrap();
    let run = |program: &Path| {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        clean_command(program).env("PATH", &path).args(["-c", "print(17)"]).stdout(writer).output().unwrap()
    };
    let direct = run(Path::new(BIN));
    assert_eq!(direct.status.code(), Some(120));
    assert_same(&direct, &run(&alias));
}

#[test]
fn scalar_launch_respects_interpreter_selection() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let alias = fixture.0.join("python3");
    symlink(BIN, &alias).unwrap();
    let later = fixture.0.join("env/bin");
    fs::create_dir_all(&later).unwrap();
    let reference = later.join("python3");
    fs::write(&reference, "#!/bin/sh\necho delegated\n").unwrap();
    fs::set_permissions(&reference, fs::Permissions::from_mode(0o755)).unwrap();
    let command = || {
        let mut cmd = clean_command(&alias);
        cmd.env("PATH", env::join_paths([&fixture.0, &later]).unwrap()).args(["-c", "print(17)"]);
        cmd
    };
    assert_eq!(command().output().unwrap().stdout, b"17\n");
    for key in ["PR_YTHON_DISABLE", "PYTHONPATH", "PYTHONUTF8", "FASTPYTHON_DISABLE", "CONDA_PREFIX", "VIRTUAL_ENV"] {
        assert_eq!(command().env(key, "1").output().unwrap().stdout, b"delegated\n", "{key}");
    }
    assert_eq!(command().env("PR_YTHON_CPYTHON", &reference).output().unwrap().stdout, b"delegated\n");
    // Native runs write no bytecode, so Docker's usual setting keeps them native.
    assert_eq!(command().env("PYTHONDONTWRITEBYTECODE", "1").output().unwrap().stdout, b"17\n");
    // Native output can be unbuffered too.
    assert_eq!(command().env("PYTHONUNBUFFERED", "1").output().unwrap().stdout, b"17\n");
    fs::write(fixture.0.join("env/pyvenv.cfg"), "").unwrap();
    assert_eq!(command().output().unwrap().stdout, b"delegated\n");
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
            &clean_command("python").args(["-c", code]).output().unwrap(),
            &clean_command(BIN).args(["-c", code]).output().unwrap(),
        );
    }
    // With no fallback available, success demonstrates this code took the native route.
    let fixture = Fixture::new();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["-c", "print('native')"]).output().unwrap();
    assert!(native.status.success());
    assert_eq!(native.stdout, b"native\n");
}

#[cfg(all(target_os = "linux", target_pointer_width = "64", any(target_arch = "x86_64", target_arch = "aarch64")))]
#[test]
fn interpreter_stack_handles_small_process_limits() {
    let recursive = "def depth(n):\n    return 1 + depth(n-1) if n else 0\nprint(depth(600))";
    let run = clean_command("/bin/sh")
        .env("PR_YTHON_JIT", "0")
        .args(["-c", "ulimit -s 256 && exec \"$@\"", "sh", BIN, "--native", "-c", recursive])
        .output()
        .unwrap();
    assert!(run.status.success() && run.stderr.is_empty(), "{run:?}");
    assert_eq!(run.stdout, b"600\n");

    // The virtual address limit prevents stack allocation. Hand off silently
    // before executing any Python, with no duplicate output.
    let run = clean_command("/bin/sh")
        .args(["-c", "ulimit -v 262144 && exec \"$@\"", "sh", BIN, "--as", "python3", "-c", "print('once')"])
        .output()
        .unwrap();
    assert!(run.status.success() && run.stderr.is_empty(), "{run:?}");
    assert_eq!(run.stdout, b"once\n");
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
            &clean_command("python").args(["-c", code]).output().unwrap(),
            &clean_command(BIN).args(["-c", code]).output().unwrap(),
        );
    }
    for (args, input) in [
        (&["-"][..], b"import sys\nprint(sys.argv[0])\n".as_slice()),
        (&["-m", "json.tool"][..], b"{\"items\":[2,3]}\n".as_slice()),
    ] {
        assert_same(
            &run_with_input(clean_command("python").args(args), input),
            &run_with_input(clean_command(BIN).args(args), input),
        );
    }
}

#[test]
fn fallback_preserves_argv_exit_status_and_signal() {
    let fixture = Fixture::new();
    let script = fixture.0.join("name with spaces.py");
    fs::write(&script, "import sys\nprint(sys.argv[1:])\nraise SystemExit(23)\n").unwrap();
    let actual = clean_command(BIN).arg(script).args(["two words", "--flag"]).output().unwrap();
    assert_eq!(actual.status.code(), Some(23));
    assert_eq!(actual.stdout, b"['two words', '--flag']\n");
    let signal = clean_command(BIN).args(["-c", "import os; os.kill(os.getpid(), 15)"]).output().unwrap();
    assert_eq!(signal.status.signal(), Some(15));
}

#[test]
fn path_and_handoff_skip_the_shim_and_keep_the_traceback() {
    let fixture = Fixture::new();
    let shim = fixture.0.join("python");
    symlink(BIN, &shim).unwrap();
    let path =
        env::join_paths(std::iter::once(fixture.0.clone()).chain(env::split_paths(&env::var_os("PATH").unwrap())))
            .unwrap();
    let resolved = clean_command(&shim).env("PATH", &path).arg("--cpython-path").output().unwrap();
    assert!(resolved.status.success(), "{:?}", resolved.stderr);
    assert_eq!(resolved.stderr, b"");
    let discovered = String::from_utf8(resolved.stdout).unwrap();
    let interpreter = Path::new(discovered.trim_end_matches('\n'));
    assert!(interpreter.is_absolute());
    assert_ne!(interpreter, shim);

    let code = "print((1).__dir__()[0]); raise ValueError('original error')";
    let expected = clean_command(interpreter).args(["-c", code]).output().unwrap();
    let explained =
        clean_command(&shim).env("PATH", path).env("PR_YTHON_EXPLAIN", "1").args(["-c", code]).output().unwrap();
    assert_eq!(explained.status, expected.status);
    assert_eq!(explained.stdout, expected.stdout);
    assert!(explained.stderr.ends_with(&expected.stderr));
    let stderr = String::from_utf8(explained.stderr).unwrap();
    assert!(stderr.contains(discovered.trim_end_matches('\n')));
    assert!(stderr.contains("with the original arguments and input"));
}

#[test]
fn native_environment_checks_exact_names_and_raw_python_prefixes() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let fixture = Fixture::new();
    let run = |key: &[u8], value: &[u8]| {
        clean_command(BIN)
            .env("PATH", &fixture.0)
            .env(OsStr::from_bytes(key), OsStr::from_bytes(value))
            .args(["-c", "print(17)"])
            .output()
            .unwrap()
    };
    for key in [
        b"PYTHON".as_slice(),
        b"PYTHON\xff",
        b"PYTHONPATH",
        b"PR_YTHON_DISABLE",
        b"PR_YTHON_CPYTHON",
        b"FASTPYTHON_DISABLE",
        b"VIRTUAL_ENV",
        b"CONDA_PREFIX",
    ] {
        let out = run(key, b"");
        assert!(matches!(out.status.code(), Some(126 | 127)), "{key:?} {out:?}");
        assert!(out.stdout.is_empty() && out.stderr.starts_with(b"error[PRY001]"), "{key:?} {out:?}");
    }
    for key in [
        b"PYTHO".as_slice(),
        b"XPYTHON",
        b"PR_YTHON_DISABLED",
        b"CONDA_PREFIX_1",
        b"VIRTUAL_ENV_PROMPT",
        b"X\xff",
        b"PYTHONDONTWRITEBYTECODE",
        b"PYTHONUNBUFFERED",
    ] {
        let out = run(key, b"\xff=PYTHONPATH=foo");
        assert!(out.status.success() && out.stderr.is_empty(), "{key:?} {out:?}");
        assert_eq!(out.stdout, b"17\n");
    }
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
    assert_eq!(lookup.stdout, b"");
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
        paths.iter().chain(paths[..1].iter()).cloned().chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let resolved = clean_command(&a).env("PATH", &path).arg("--cpython-path").output().unwrap();
    assert!(resolved.status.success());
    let resolved = String::from_utf8(resolved.stdout).unwrap();
    assert!(!Path::new(resolved.trim_end_matches('\n')).starts_with(&fixture.0));
    // Shims that kept forwarding to each other would never finish.
    let mut fallback = clean_command(&a)
        .env("PATH", path)
        .args(["-c", "import sys; print(sys.version_info.major)"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while fallback.try_wait().unwrap().is_none() {
        if start.elapsed() >= Duration::from_secs(5) {
            fallback.kill().unwrap();
            let output = fallback.wait_with_output().unwrap();
            panic!("copied shims failed to reach CPython in five seconds: {output:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let fallback = fallback.wait_with_output().unwrap();
    assert!(fallback.status.success(), "{fallback:?}");
    assert_eq!(fallback.stdout, b"3\n");
}

#[test]
fn explicit_interpreter_binding_returns_the_selected_path() {
    let direct = clean_command("python").args(["-c", "import sys; print(sys.executable)"]).output().unwrap();
    assert!(direct.status.success());
    let python = String::from_utf8(direct.stdout).unwrap();
    let python = python.trim_end_matches('\n');
    let lookup = clean_command(BIN).env("PR_YTHON_CPYTHON", python).arg("--cpython-path").output().unwrap();
    assert!(lookup.status.success());
    assert_eq!(lookup.stdout, format!("{python}\n").as_bytes());
    let invalid = clean_command(BIN).env("PR_YTHON_CPYTHON", BIN).args(["-c", "import json"]).output().unwrap();
    assert!(!invalid.status.success());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("separate interpreter"));
}

#[test]
fn native_probe_and_handoff_agree_on_the_first_virtualenv() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    // The system reports the working directory without symbolic links.
    let root = fixture.0.canonicalize().unwrap();
    let earlier = root.join("earlier");
    let shim = root.join("shim");
    let later = root.join("later");
    for dir in [&earlier, &shim, &later] {
        fs::create_dir(dir).unwrap();
    }
    let launcher = shim.join("python3");
    symlink(BIN, &launcher).unwrap();
    for dir in [&earlier, &later] {
        let candidate = dir.join("python3");
        fs::write(&candidate, "#!/bin/sh\nprintf '%s\\n' \"$0\"\n").unwrap();
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(later.join("pyvenv.cfg"), "").unwrap();
    let relative = PathBuf::from("later");
    for dirs in [vec![&shim, &shim, &later], vec![&earlier, &shim, &earlier, &later], vec![&shim, &relative]] {
        let result = clean_command(&launcher)
            .current_dir(&root)
            .env("PATH", env::join_paths(dirs).unwrap())
            .args(["-c", "print('native')"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(result.stdout, format!("{}/python3\n", later.display()).as_bytes());
    }
}

#[test]
fn path_selected_virtualenv_runs_its_startup_hooks() {
    let fixture = Fixture::new();
    let venv = fixture.0.join("env");
    let created = clean_command("python").args(["-m", "venv", "--without-pip"]).arg(&venv).output().unwrap();
    assert!(created.status.success(), "{created:?}");
    let interpreter = venv.join("bin/python");
    let purelib = clean_command(&interpreter)
        .args(["-c", "import sysconfig; print(sysconfig.get_path('purelib'))"])
        .output()
        .unwrap();
    let purelib = String::from_utf8(purelib.stdout).unwrap();
    fs::write(Path::new(purelib.trim_end_matches('\n')).join("sitecustomize.py"), "print('startup hook')\n").unwrap();
    let path =
        env::join_paths(std::iter::once(venv.join("bin")).chain(env::split_paths(&env::var_os("PATH").unwrap())))
            .unwrap();
    let result = clean_command(BIN).env("PATH", path).args(["-c", "print('script')"]).output().unwrap();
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
    assert_eq!(output.stderr, b"");
}

#[test]
fn checked_integer_programs_match_cpython() {
    let fixture = Fixture::new();
    let mut code = "print(6 * (7 + 2))\nprint(20 - 5 - 3)\nprint(-2 * -3)\nprint(5--3)\n".to_owned();
    for a in -8..=8 {
        for b in [-7, -3, 2, 5] {
            writeln!(code, "print({a}//{b})\nprint({a}%{b})").unwrap();
        }
    }
    let direct = clean_command("python").args(["-c", &code]).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["-c", &code]).output().unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(&direct, &native);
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
            &clean_command("python").args(["-c", code]).output().unwrap(),
            &clean_command(BIN).args(["-c", code]).output().unwrap(),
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
                writeln!(code, "print(sum(range({start}, {stop}, {step})))").unwrap();
            }
        }
    }
    code.push_str("print(sum(range(9)))\nprint(2 * sum(range(-11, 27, 3)))\n");
    let expected = clean_command("python").args(["-c", &code]).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["-c", &code]).output().unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(&expected, &native);

    let bad = "print('first')\nprint(sum(range(1, 2, 0)))";
    assert_same(
        &clean_command("python").args(["-c", bad]).output().unwrap(),
        &clean_command(BIN).args(["-c", bad]).output().unwrap(),
    );
}

#[test]
fn python_file_runs_compiled_instructions_without_cpython() {
    let fixture = Fixture::new();
    let path = fixture.0.join("arithmetic.py");
    fs::write(&path, "base = 104\nextra = 8\nbase = base + extra\nprint(base * 3)\n").unwrap();
    let expected = clean_command("python").arg(&path).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    for arguments in [vec![path.as_path()], vec![Path::new("--native"), path.as_path()]] {
        let native = clean_command(BIN).env("PATH", &fixture.0).args(arguments).output().unwrap();
        assert_same(&expected, &native);
    }
}

#[test]
fn unsupported_file_uses_original_cpython_or_native_diagnostic() {
    let fixture = Fixture::new();
    let path = fixture.0.join("fallback.py");
    fs::write(&path, "n = 10\nprint(n)\nprint(n.__dir__()[0])\n").unwrap();
    assert_same(
        &clean_command("python").arg(&path).output().unwrap(),
        &clean_command(BIN).arg(&path).output().unwrap(),
    );
    let strict = clean_command(BIN).arg("--native").arg(&path).output().unwrap();
    assert!(!strict.status.success());
    assert_eq!(strict.stdout, b"");
    let stderr = String::from_utf8_lossy(&strict.stderr);
    assert!(stderr.contains("error[PRY006]"), "{stderr}");
    assert!(stderr.contains("--cpython-path"), "{stderr}");
}

#[test]
fn python_json_file_runs_without_cpython_and_matches_serialization() {
    let fixture = Fixture::new();
    let input = fixture.0.join("sample.json");
    fs::write(&input, r#"{"meta":{"z":1,"a":"café 🚀","z":9,"truth":true,"nil":null},"items":[17,42]}"#).unwrap();
    let script = fixture.0.join("json_work.py");
    fs::write(&script, "import json\nimport sys\nfrom pathlib import Path\ndata = json.loads(Path(sys.argv[1]).read_text(encoding='utf-8'))\nprint(data['items'][1])\nprint(len(data['meta']['a']))\nprint(data['meta']['truth'])\nprint(json.dumps(data['meta']))\n").unwrap();
    let expected = clean_command("python").arg(&script).arg(&input).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    let native = clean_command(BIN).arg("--native").arg(&script).arg(&input).env("PATH", &fixture.0).output().unwrap();
    assert!(native.status.success(), "{native:?}");
    assert_same(&expected, &native);
    let automatic = clean_command(BIN).arg(&script).arg(&input).env("PATH", &fixture.0).output().unwrap();
    assert_same(&expected, &automatic);
}

#[test]
fn json_floats_and_local_import_shadowing_match_cpython() {
    let fixture = Fixture::new();
    let input = fixture.0.join("sample.json");
    fs::write(&input, r#"{"flag":true,"value":1.25}"#).unwrap();
    let script = fixture.0.join("json_work.py");
    fs::write(&script, "import json\nimport sys\nfrom pathlib import Path\ndata = json.loads(Path(sys.argv[1]).read_text())\nprint(data['flag'])\nprint(json.dumps(data['value']))\n").unwrap();
    let run = |program: &str| clean_command(program).arg(&script).arg(&input).output().unwrap();
    assert_same(&run("python"), &run(BIN));
    fs::write(
        fixture.0.join("json.py"),
        "def loads(_):\n    return {'flag': 'local import', 'value': 7}\ndef dumps(value):\n    return str(value)\n",
    )
    .unwrap();
    let expected = run("python");
    assert!(expected.status.success());
    assert_eq!(expected.stdout, b"local import\n7\n");
    assert_same(&expected, &run(BIN));
}

#[test]
fn python3_alias_and_path_shim_choose_python3_for_fallback() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let earlier = fixture.0.join("earlier");
    let later = fixture.0.join("later");
    fs::create_dir(&earlier).unwrap();
    fs::create_dir(&later).unwrap();
    for (path, text) in [(earlier.join("python"), "wrong"), (later.join("python3"), "python3 fallback")] {
        fs::write(&path, format!("#!/bin/sh\nprintf '%s\\n' '{text}'\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let shim = earlier.join("python3");
    symlink(BIN, &shim).unwrap();
    let bin_dir = Path::new(BIN).parent().unwrap();
    let path = env::join_paths([&earlier, &later, bin_dir]).unwrap();
    let selected = clean_command(&shim).env("PATH", &path).args(["-c", "import unittest"]).output().unwrap();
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
    assert_eq!(output.stdout, format!("[3]\npython3 fallback\n{}\n", later.join("python3").display()).as_bytes());
}

#[test]
fn uncaught_exceptions_from_stdin_match_cpython_and_mostly_stay_native() {
    let program = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tracebacks/cases.py")).unwrap();
    let fixture = Fixture::new();
    let native = [
        "nested",
        "method",
        "prop",
        "lambda",
        "genexpr",
        "listcomp",
        "user",
        "chain",
        "context",
        "classbody",
        "sorted",
        "map",
        "next",
        "open",
        "attr",
        "unpack",
        "assert",
        "dictmethod",
        "strfmt",
        "intconv",
        "decorated",
        "gennested",
        "genloop",
        "genbody",
        "genfrom",
        "genstop",
        "gencomp",
        "sysexit",
        "printed",
    ];
    // Frames of json and pathlib are read from CPython's library, which the last check hides.
    // CPython would also show frames of posixpath or collections, a multi-line generator
    // expression reports the line of the part that failed, notes are not native, and keyword
    // errors can carry qualified names and "Did you mean" hints.
    let handed_off = ["json", "pathread", "ospath", "genmulti", "reraise", "counter", "note", "kwerr"];
    for case in native.iter().chain(&handed_off) {
        let actual = run_with_input(clean_command(BIN).args(["-", case]), &program);
        let expected = reference(&[&actual], |run| run(clean_command("python3").args(["-", case]), &program));
        assert_same(&expected, &actual);
        // With both streams on one pipe, stdout is flushed before the traceback, as in CPython.
        let merged = |interpreter: &str| {
            run_with_input(clean_command("sh").args(["-c", "\"$0\" - \"$1\" 2>&1", interpreter, case]), &program)
        };
        assert_same(&merged("python3"), &merged(BIN));
        if native.contains(case) {
            // No CPython on PATH: the traceback must come from pr-ython itself.
            let alone = run_with_input(clean_command(BIN).env("PATH", &fixture.0).args(["-", case]), &program);
            assert_same(&expected, &alone);
        }
    }
}

/// The source lines of a module have markers, even where the program has no source lines.
#[test]
fn tracebacks_through_project_modules_match_cpython() {
    let fixture = Fixture::new();
    let (dir, empty) = (fixture.0.join("project"), fixture.0.join("empty"));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(&empty).unwrap();
    let module = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tracebacks/helpmod.py");
    fs::copy(module, dir.join("helpmod.py")).unwrap();
    let native = [
        "outer(0)",
        "nested(0)",
        "alone(0)",
        "multi(0)",
        "opened('/nope')",
        "looped(1)",
        "boxed('x')",
        "raises(3)",
        "checks(2)",
        "chained(0)",
        "comp([0])",
        "Box(1).run('b')",
        "Box(1).run(5)",
    ];
    let handed_off = ["read('/nope')", "recurse(6)", "keyed([0])", "unpacked([1])", "attribute(3)", "gen([0])"];
    for call in native.iter().chain(&handed_off) {
        let program = format!("import helpmod\nhelpmod.{call}\n");
        let run = |command: &mut Command| run_with_input(command.arg("-").current_dir(&dir), program.as_bytes());
        let actual = run(&mut clean_command(BIN));
        let expected =
            reference(&[&actual], |run| run(clean_command("python3").arg("-").current_dir(&dir), program.as_bytes()));
        assert_eq!(expected.status.code(), Some(1), "{call}");
        assert_same(&expected, &actual);
        if native.contains(call) {
            // No CPython on PATH: the traceback must come from pr-ython itself.
            assert_same(&expected, &run(clean_command(BIN).env("PATH", &empty)));
        }
    }
}

/// The status, stdout and stderr of a program run in a new directory.
type Seen = (ExitStatus, Vec<u8>, String);

/// Runs `code` from standard input, and as `prog.py`, in a new directory with some files.
fn run_among_files(run: Run, interpreter: &str, args: &[&str], code: &str) -> Seen {
    let fixture = Fixture::new();
    let root = &fixture.0;
    fs::create_dir(root.join("d")).unwrap();
    fs::write(root.join("d/x"), "1").unwrap();
    fs::write(root.join("f"), "not json").unwrap();
    fs::write(root.join("bad"), "{\"a\": 1,\n \"b\" 2}").unwrap();
    fs::write(root.join("bin"), b"\xff\xfe\x00abc").unwrap();
    fs::write(root.join("prog.py"), code).unwrap();
    let input = if args.contains(&"-") { code.as_bytes() } else { b"" };
    let output = run(clean_command(interpreter).args(args).current_dir(root), input);
    let shown = String::from_utf8(output.stderr).unwrap().replace(root.to_str().unwrap(), "ROOT");
    (output.status, output.stdout, shown)
}

/// Runs `code` through the launcher and natively, and describes each run that differs from
/// `CPython`'s. The native one may, if it `declines`.
fn differences_among_files(args: &[&str], code: &str, declines: bool) -> String {
    let mode = if declines { ["--as", "python3"].as_slice() } else { &["--native"] };
    let actual = run_among_files(run_with_input, BIN, &[mode, args].concat(), code);
    let expected = reference(&[&actual], |run| run_among_files(run, "python3", args, code));
    if actual == expected {
        return String::new();
    }
    format!("{args:?} {code}: {actual:?}\n  expected {expected:?}\n")
}

/// The marks `CPython` puts under the part of a source line that failed.
#[test]
fn uncaught_errors_of_commands_and_files_match_cpython() {
    let lines =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tracebacks/lines.txt")).unwrap();
    let mut failures = String::new();
    for (i, line) in lines.lines().filter(|line| line.starts_with([' ', '!'])).enumerate() {
        let (mark, code) = line.split_at(2);
        let code = code.replace("\\n", "\n");
        // How a traceback quotes a file and a command differs in the same way for all of them.
        let program = if i % 4 == 0 { ["prog.py"].as_slice() } else { &["-c", &code] };
        failures += &differences_among_files(program, &code, mark == "! ");
    }
    assert!(failures.is_empty(), "{failures}");
}

/// Frames of pathlib, subprocess and json, the line a traceback names, and what re-raising,
/// `finally` and `__context__` do to it.
#[test]
fn uncaught_library_errors_match_cpython_and_stay_native() {
    let programs =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tracebacks/programs.txt"))
            .unwrap();
    let mut failures = String::new();
    for program in programs.split("### ").skip(1) {
        let (title, code) = program.split_once('\n').unwrap();
        failures += &differences_among_files(&["-"], code, title.ends_with(" handoff"));
    }
    assert!(failures.is_empty(), "{failures}");
}

/// The marks under statements on several lines, what the messages propose, and syntax errors.
#[test]
fn uncaught_errors_of_programs_match_cpython_and_stay_native() {
    let programs =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/tracebacks/files.txt")).unwrap();
    let mut failures = String::new();
    for program in programs.split("### ").skip(1) {
        let (title, code) = program.split_once('\n').unwrap();
        for args in [["prog.py"].as_slice(), &["-c", code]] {
            failures += &differences_among_files(args, code, title.ends_with(" handoff"));
        }
    }
    assert!(failures.is_empty(), "{failures}");
}

#[test]
fn a_failed_write_before_any_effect_still_hands_off() {
    // Opening for writing, writing a whole file, or removing one either happens or changes
    // nothing, so a failure before any other effect leaves the run free to go to CPython,
    // whose traceback includes its library frames and caret lines.
    let fixture = Fixture::new();
    let missing = fixture.0.join("missing").join("file.txt");
    for code in [
        "import sys\nprint('before')\nopen(sys.argv[1], 'w')\n",
        "import sys, pathlib\nprint('before')\npathlib.Path(sys.argv[1]).write_text('x')\n",
        "import sys, os\nprint('before')\nos.remove(sys.argv[1])\n",
    ] {
        let expected = clean_command("python3").args(["-c", code]).arg(&missing).output().unwrap();
        let actual = clean_command(BIN).args(["-c", code]).arg(&missing).output().unwrap();
        assert_eq!(actual.status, expected.status, "{code}");
        assert_eq!(actual.stdout, expected.stdout, "{code}");
        assert_eq!(String::from_utf8_lossy(&actual.stderr), String::from_utf8_lossy(&expected.stderr), "{code}");
    }
}

#[test]
fn side_effects_run_natively_by_default_and_delegate_on_request() {
    let fixture = Fixture::new();
    let destination = fixture.0.join("output");
    let code = "import subprocess, sys\nwith open(sys.argv[1], 'a') as f:\n    f.write('once')\nr = subprocess.run(['/bin/echo', 'child'], capture_output=True, text=True)\nprint(r.returncode, r.stdout.strip())\nprint('done')\n";
    // No CPython on PATH: the write and the subprocess must run natively, once.
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["-c", code]).arg(&destination).output().unwrap();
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
    assert_same(&expected, &automatic);
    let fixture = Fixture::new();
    let native = run_with_input(
        clean_command(BIN).env("PATH", &fixture.0).args(["--native", "-"]),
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
    let expected = clean_command("python3").args(["-c", code]).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["--native", "-c", code]).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(&expected, &native);
}

#[test]
fn invalid_json_extra_positional_arguments_delegate_to_cpython() {
    let code = "import json; print(json.loads('1', 2))";
    assert_same(
        &clean_command("python3").args(["-c", code]).output().unwrap(),
        &clean_command(BIN).args(["--as", "python3", "-c", code]).output().unwrap(),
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
    let expected = clean_command("python3").args(["-c", code]).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["--native", "-c", code]).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(&expected, &native);
}

#[test]
fn automatic_exit_flushes_output_and_strict_exit_drops_buffered_files() {
    let fixture = Fixture::new();
    let output = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["-c", "import sys\nprint('stdout', end='')\nprint('stderr', file=sys.stderr)\nsys.exit(27)"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(27), "{output:?}");
    assert_eq!(output.stdout, b"stdout");
    assert_eq!(output.stderr, b"stderr\n");

    let file = fixture.0.join("buffered");
    let strict = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", "import sys\nf = open(sys.argv[1], 'w')\nf.write('buffered')"])
        .arg(&file)
        .output()
        .unwrap();
    assert!(strict.status.success(), "{strict:?}");
    assert_eq!(fs::read(file).unwrap(), b"buffered");
}

#[test]
fn exit_flushes_live_writers_without_delaying_early_close() {
    let fixture = Fixture::new();
    let text = fixture.0.join("text");
    let binary = fixture.0.join("binary");
    let code = r"import sys
f = open(sys.argv[1], 'w')
f.write('before')
f = None
print(open(sys.argv[1]).read())
f = open(sys.argv[1], 'a')
f.write(' after')
g = open(sys.argv[2], 'wb')
g.write(b'\x00abc')
files = [g]
files.append(files)
g = None
";
    for mode in [vec!["--as", "python3"], vec!["--native"]] {
        for (end, status) in [("", 0), ("sys.exit(27)", 27), ("raise ValueError('oops')", 1)] {
            fs::write(&binary, b"old").unwrap();
            let output = clean_command(BIN)
                .env("PATH", &fixture.0)
                .args(&mode)
                .arg("-c")
                .arg(format!("{code}{end}"))
                .arg(&text)
                .arg(&binary)
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(status), "{output:?}");
            assert_eq!(output.stdout, b"before\n", "{output:?}");
            assert_eq!(fs::read(&text).unwrap(), b"before after", "{mode:?} {end}");
            assert_eq!(fs::read(&binary).unwrap(), b"\x00abc", "{mode:?} {end}");
        }
    }
}

#[test]
fn committed_output_cannot_trigger_a_second_append() {
    let fixture = Fixture::new();
    let marker = fixture.0.join("effects");
    // Fill the speculative output log exactly. After the append commits
    // it, stdout must stream directly without requesting a CPython replay.
    let code = r"import sys
chunk = 'a' * 65536
for i in range(1024):
    print(chunk, end='')
with open(sys.argv[1], 'a') as f:
    f.write('once')
print(chunk)
";
    let output =
        clean_command(BIN).args(["--as", "python3", "-c", code]).arg(&marker).stdout(Stdio::null()).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&marker).unwrap(), b"once");
}

#[test]
fn file_text_decoding_matches_cpython_with_invalid_bytes_and_newlines() {
    let fixture = Fixture::new();
    let file = fixture.0.join("mixed-encoding.txt");
    fs::write(&file, b"a\xef\xbf\xbd\xffb\r\nc\rd\n").unwrap();
    let code = r"import json
import sys
from pathlib import Path
path = Path(sys.argv[1])
print(json.dumps(path.read_text(encoding='utf-8', errors='ignore')))
with open(path, encoding='utf-8', errors='replace', newline='') as stream:
    print(json.dumps(stream.read()))
";
    let expected = clean_command("python3").args(["-c", code]).arg(&file).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["--native", "-c", code]).arg(&file).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{native:?}");
    assert_same(&expected, &native);
}

#[test]
fn json_reductions_defer_to_normal_execution_for_other_data() {
    let fixture = Fixture::new();
    let input = fixture.0.join("reductions.json");
    let code = r"import json
import sys
data = json.load(open(sys.argv[1], encoding='utf-8'))
print(len(data['rows']))
print(sum(row['v'] for row in data['rows']))
print(min(row['v'] for row in data['rows']))
";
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
        let expected = clean_command("python3").args(["-c", code]).arg(&input).output().unwrap();
        let actual = clean_command(BIN).args(["--as", "python3", "-c", code]).arg(&input).output().unwrap();
        assert_same(&expected, &actual);
    }
}

#[test]
fn native_range_reductions_match_cpython_at_integer_limits() {
    let fixture = Fixture::new();
    let code = r"for start in range(-4, 5):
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
";
    let expected = clean_command("python3").args(["-c", code]).output().unwrap();
    let native = clean_command(BIN).env("PATH", &fixture.0).args(["--native", "-c", code]).output().unwrap();
    assert!(expected.status.success(), "{expected:?}");
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    assert_same(&expected, &native);

    // CPython would have to walk this range to compute either extremum.
    let native = clean_command(BIN)
        .env("PATH", &fixture.0)
        .args(["--native", "-c", "r = range(-9223372036854775807, 9223372036854775807)\nprint(min(r), max(r), all(r))"])
        .output()
        .unwrap();
    assert!(native.status.success(), "{}", String::from_utf8_lossy(&native.stderr));
    assert_eq!(native.stdout, b"-9223372036854775807 9223372036854775806 False\n");
}
#[test]
fn automatic_path_reads_preserve_bytes_and_newlines_without_python() {
    let fixture = Fixture::new();
    let path = fixture.0.join("document.txt");
    let script = r"from pathlib import Path
import sys
p = Path(sys.argv[1])
print(p.read_bytes())
for newline in (None, '', '\n'):
    for errors in ('replace', 'ignore'):
        print(repr(p.read_text(encoding='utf-8', errors=errors, newline=newline)))
";
    for data in [b"".as_slice(), b"\0hello", "Ω🦀\r\nline\rnext\n".as_bytes(), b"\xf0\xff\n\x00\xce"] {
        fs::write(&path, data).unwrap();
        let reference = clean_command("python3").args(["-c", script]).arg(&path).output().unwrap();
        let result = clean_command(BIN)
            .env("PATH", &fixture.0)
            .args(["--as", "python3", "-c", script])
            .arg(&path)
            .output()
            .unwrap();
        assert!(reference.status.success(), "{reference:?}");
        assert_same(&reference, &result);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn automatic_path_reads_handle_zero_reported_length() {
    let fixture = Fixture::new();
    // A process-local file that is nonempty even though stat reports zero.
    let script = r"from pathlib import Path
p = Path('/proc/self/stat')
print(len(p.read_bytes()) > 0, len(p.read_text()) > 0)";
    if !Path::new("/proc/self/stat").is_file() {
        return;
    }
    let output = clean_command(BIN).env("PATH", &fixture.0).args(["--as", "python3", "-c", script]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"True True\n");
}

/// Output that cannot be written is an error for `CPython`, at the latest when it exits. Losing
/// it silently would leave an empty file behind and a zero status.
#[cfg(target_os = "linux")]
#[test]
fn unwritable_and_closed_standard_streams_match_cpython() {
    let fixture = Fixture::new();
    let effect = format!("open({:?}, 'w').write('x')", fixture.0.join("effect"));
    let after_effect = format!("{effect}\nimport sys\nfor i in range(3000): print(i)\nsys.stderr.write('not reached')");
    let caught = format!(
        "{effect}\nimport sys\ntry:\n    for i in range(3000): print(i)\nexcept OSError as error:\n    sys.stderr.write('caught %r\\n' % error)"
    );
    let programs = [
        "print(17)",
        "print('x' * 9000)",
        "print('x', flush=True)",
        "print('x'); raise SystemExit(3)",
        "print('x'); 1 / 0",
        "import sys\nsys.stdout.write('q' * 8191)\nsys.stdout.write('q')\nsys.stderr.write('still\\n')",
        "import sys\nprint('a')\nsys.stdout.flush()\nprint('b')",
        "import sys\nprint(sys.stdin.read())",
        "import sys\nsys.stderr.write('e')\nprint(2)",
        effect.as_str(),
        after_effect.as_str(),
        caught.as_str(),
    ];
    let redirections = [
        ">/dev/full",
        "2>/dev/full",
        ">/dev/full 2>&1",
        "</dev/null >&-",
        "<&-",
        "</dev/null 2>&-",
        "<&- >&- 2>&-",
        "</dev/null 1</dev/null",
    ];
    for program in programs {
        for redirection in redirections {
            let run = |interpreter: &str| {
                let script = format!("exec \"$0\" -c \"$1\" {redirection}");
                let mut command = clean_command("sh");
                command.args(["-c", &script, interpreter, program]).stdin(std::process::Stdio::null());
                command.output().unwrap()
            };
            let (direct, shim) = (run("python3"), run(BIN));
            assert_eq!(shim, direct, "{program:?} {redirection}");
        }
    }
}

/// With both streams in one pipe or file, when each is written decides what the reader sees.
#[test]
fn merged_standard_streams_interleave_like_cpython() {
    let fixture = Fixture::new();
    let script = fixture.0.join("script.py");
    let warn = "\n    if i % 7 == 0: print('warn', i, file=sys.stderr)";
    for body in [
        "print('out'); sys.stderr.write('partial'); sys.stderr.write('line\\n'); print('more')".to_owned(),
        format!("for i in range(3000):\n    print('row', i){warn}"),
        format!("for i in range(40000):\n    print('row', i){warn}"),
        "for i in range(30): sys.stdout.write('b' * 8191); sys.stderr.write('x\\n')".to_owned(),
        "print('a' * 50000, 'b' * 50000, 'c' * 50000, sep='-'); sys.stderr.write('x\\n')".to_owned(),
        "sys.stdout.write('a' * 131072); sys.stderr.write('x\\n'); sys.stdout.write('b' * 131071); sys.stderr.write('y\\n')"
            .to_owned(),
        "sys.stderr.write('e' * 9000); print('a'); sys.stdout.flush(); sys.stderr.write('g'); print('z')".to_owned(),
        "import subprocess\nprint('mine')\nsubprocess.run(['echo', 'child'])\nprint('mine', flush=True)\nsubprocess.run(['echo', 'child'])"
            .to_owned(),
        "print('a'); sys.stderr.write('e'); sys.exit('bye')".to_owned(),
        "print('a'); sys.stderr.write('e'); 1 / 0".to_owned(),
    ] {
        let program = format!("import sys\n{body}");
        fs::write(&script, &program).unwrap();
        for (arguments, unbuffered) in [["-c", program.as_str()].as_slice(), &[script.to_str().unwrap()]]
            .into_iter()
            .flat_map(|arguments| [(arguments, false), (arguments, true)])
        {
            let run = |interpreter: &str| {
                let mut command = clean_command("sh");
                command.args(["-c", "exec \"$@\" 2>&1", "sh", interpreter]).args(arguments);
                if unbuffered {
                    command.env("PYTHONUNBUFFERED", "1");
                }
                command.output().unwrap()
            };
            let (direct, shim) = (run("python3"), run(BIN));
            assert!(shim == direct, "{arguments:?} unbuffered={unbuffered}");
        }
    }
}

#[test]
fn uv_shim_runs_standalone_natively_and_delegates_others() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = Fixture::new();
    let fake_bin = fixture.0.join("fake");
    let shim_dir = fixture.0.join("shims");
    let clean_dir = fixture.0.join("clean");
    let proj_dir = fixture.0.join("proj");
    let home_dir = fixture.0.join("home");
    fs::create_dir(&fake_bin).unwrap();
    fs::create_dir(&shim_dir).unwrap();
    fs::create_dir(&clean_dir).unwrap();
    fs::create_dir(&proj_dir).unwrap();
    fs::create_dir(&home_dir).unwrap();

    let uv_shim = shim_dir.join("uv");
    symlink(BIN, &uv_shim).unwrap();

    let fake_uv = fake_bin.join("uv");
    let marker = fixture.0.join("delegated.txt");
    fs::write(
        &fake_uv,
        format!("#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nprintf 'FAKE_UV:%s\\n' \"$*\"\n", marker.display()),
    )
    .unwrap();
    let mut perms = fs::metadata(&fake_uv).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&fake_uv, perms).unwrap();

    let path = env::join_paths([shim_dir, fake_bin].into_iter().chain(env::split_paths(&reference_path()))).unwrap();
    let run_uv = |cwd: &Path, args: &[&str]| {
        let mut cmd = clean_command(&uv_shim);
        cmd.current_dir(cwd)
            .env("PATH", &path)
            .env("HOME", &home_dir)
            .env("XDG_CONFIG_HOME", home_dir.join(".config"))
            .args(args);
        cmd.output().unwrap()
    };

    // Standalone `uv run --no-project python3 -c ...` runs natively without invoking fake uv.
    let out = run_uv(&clean_dir, &["run", "--no-project", "python3", "-c", "import json; print(json.dumps([1, 2]))"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"[1, 2]\n");
    assert!(!marker.exists(), "standalone uv run should not delegate to real uv");

    // Standalone `uv run script.py` outside any project runs natively.
    let plain_script = clean_dir.join("plain.py");
    fs::write(&plain_script, "print('hello_uv')\n").unwrap();
    let out = run_uv(&clean_dir, &["run", plain_script.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"hello_uv\n");
    assert!(!marker.exists(), "plain script uv run should not delegate to real uv");

    // Standalone `uv run --no-project python3 -c` accessing sys.executable either matches CPython
    // natively (Linux) or delegates cleanly to real uv (e.g. macOS framework Python).
    let cpy_exe = clean_command("python3").args(["-c", "import sys; print(sys.executable)"]).output().unwrap();
    let out = run_uv(&clean_dir, &["run", "--no-project", "python3", "-c", "import sys; print(sys.executable)"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        (out.stdout == cpy_exe.stdout && !marker.exists()) || out.stdout.starts_with(b"FAKE_UV:"),
        "unexpected sys.executable output: {out:?} (cpy={cpy_exe:?})"
    );

    // Unsupported Python flag (-m) delegates cleanly to real uv.
    let out = run_uv(&clean_dir, &["run", "--no-project", "python3", "-m", "nonexistent_mod"]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAKE_UV:"));

    // PEP 723 inline script metadata delegates to real uv even with --no-project.
    let pep723 = clean_dir.join("meta.py");
    fs::write(&pep723, "# /// script\n# dependencies = []\n# ///\nprint('meta')\n").unwrap();
    let out = run_uv(&clean_dir, &["run", "--no-project", pep723.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAKE_UV:"));

    // Project directory (pyproject.toml) delegates unless --no-project is passed.
    fs::write(proj_dir.join("pyproject.toml"), "[project]\nname = 'demo'\n").unwrap();
    let proj_script = proj_dir.join("run.py");
    fs::write(&proj_script, "print('proj')\n").unwrap();
    let out = run_uv(&proj_dir, &["run", proj_script.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAKE_UV:"));

    // Running a script living inside a project dir from a clean cwd also delegates.
    let out = run_uv(&clean_dir, &["run", proj_script.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAKE_UV:"));

    // Non-run subcommands and dependency flags delegate straight to real uv.
    for args in [["--version"].as_slice(), &["pip", "list"], &["run", "--with", "foo", "python3", "-c", "pass"]] {
        let out = run_uv(&clean_dir, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("FAKE_UV:"), "{args:?}: {out:?}");
    }
}

#[test]
fn the_version_text_is_that_of_the_interpreter() {
    let code = "import sys; print(sys.version); print(sys.version_info, sys.hexversion)";
    let expected = clean_command("python3").args(["-c", code]).output().unwrap();
    let actual = clean_command(BIN).args(["--as", "python3", "--native", "-c", code]).output().unwrap();
    // It is read from the interpreter's program, which not every build has it in.
    if actual.status.success() {
        assert_same(&expected, &actual);
    } else {
        assert!(String::from_utf8_lossy(&actual.stderr).contains("not runnable natively: "));
    }
    let direct = clean_command(BIN).args(["--as", "python3", "-c", code]).output().unwrap();
    assert_same(&expected, &direct);
}

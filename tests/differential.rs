//! Exercises ordinary python3 entry points against the installed `CPython`.

use std::collections::HashSet;
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

mod common;

const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let index = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("pr-ython-differential-{}-{index}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("empty-path")).unwrap();
        Self(path)
    }

    fn command(&self, launcher: bool, no_python: bool) -> Command {
        let mut command = Command::new(if launcher { BIN } else { "python3" });
        self.clean(&mut command);
        if launcher {
            command.args(["--as", "python3"]);
        }
        if no_python {
            command.env("PATH", self.0.join("empty-path"));
        }
        command
    }

    /// `program args` with at most 2 GiB of address space, so a runaway allocation fails with
    /// `MemoryError` instead of exhausting the machine.
    fn capped(&self, program: &str, args: &[&str]) -> Output {
        let mut command = Command::new("sh");
        self.clean(&mut command);
        // Generated programs are short. Where pr-ython must run them, compile whatever is hot.
        if args.first() == Some(&"--native") {
            command.env("PR_YTHON_JIT", "eager");
        }
        command.args(["-c", "ulimit -v 2097152 && exec \"$@\"", "sh", program]).args(args).output().unwrap()
    }

    fn clean(&self, command: &mut Command) {
        for (name, _) in env::vars_os() {
            let name_bytes = name.as_encoded_bytes();
            if name_bytes.starts_with(b"PYTHON")
                || name_bytes.starts_with(b"PR_YTHON")
                || matches!(name.to_str(), Some("FASTPYTHON_DISABLE" | "VIRTUAL_ENV" | "CONDA_PREFIX" | "BASH_ENV"))
            {
                command.env_remove(name);
            }
        }
        command.env("PATH", common::reference_path());
        command.current_dir(&self.0);
    }

    fn output(&self, launcher: bool, no_python: bool, args: &[&str]) -> Output {
        self.command(launcher, no_python).args(args).output().unwrap()
    }

    fn has_package(&self, name: &str) -> bool {
        self.output(
            false,
            false,
            &["-c", "import importlib.util, sys; sys.exit(importlib.util.find_spec(sys.argv[1]) is None)", name],
        )
        .status
        .success()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_same(label: &str, expected: &Output, actual: &Output) {
    assert_eq!(actual.status, expected.status, "{label}: {actual:?}");
    assert_eq!(actual.stdout, expected.stdout, "{label}: stdout");
    assert_eq!(actual.stderr, expected.stderr, "{label}: stderr");
}

fn assert_delegates(label: &str, without_python: &Output) {
    assert_eq!(without_python.status.code(), Some(127), "{label}: {without_python:?}");
    assert!(without_python.stdout.is_empty(), "{label}: code ran before fallback");
    assert!(without_python.stderr.starts_with(b"error[PRY001]"), "{label}: {without_python:?}");
}

struct Group {
    name: &'static str,
    imports: &'static str,
    expressions: Vec<String>,
}

fn expressions(name: &'static str, imports: &'static str) -> Group {
    Group { name, imports, expressions: Vec::new() }
}

const TEXT: &[&str] = &[
    r"''",
    r"'alpha'",
    r"' a B  c '",
    r"'a,b,,c,'",
    r"'\t \nb \r\n'",
    r"'  '",
    r"'\x1cA\x1fB\x1ec'",
    r"'café LÉON'",
    r"'ÉTÉ 🐍 café '",
    r"'世界，世界'",
    r"'\u00a0hi\u2003world\u202f'",
    r"'naïve\u2028κόσμος\x85sí'",
    r"'α\r\nß\r💡\n'",
    r"'a\x00a\x00b'",
    r#"'"a" \''"#,
    r"'MiXeD-ASCII-123'",
    r"'ΣΟΣİßéK'",
    r"'e\u0301 é'",
];

fn string_cases() -> Vec<Group> {
    let mut splitting = expressions("split", "");
    let mut searching = expressions("search", "");
    let mut replacement = expressions("replace", "");
    let mut casing = expressions("case and trim", "");
    let mut joined = expressions("join and encoding", "");
    for &subject in TEXT {
        for method in ["split", "rsplit"] {
            for separator in ["None", "','", "' '", "'a'", "'é'", "'💡'", r"'\r\n'"] {
                for width in [-2, 0, 1, 3] {
                    splitting.expressions.push(format!("{subject}.{method}({separator}, {width})"));
                }
            }
        }
        for keep in ["False", "True"] {
            splitting.expressions.push(format!("{subject}.splitlines(keepends={keep})"));
        }
        for method in ["find", "rfind", "count", "startswith", "endswith"] {
            for needle in ["''", "'a'", "'é'", r"'\x00'"] {
                for (start, end) in [("-7", "4"), ("0", "None"), ("1", "-1"), ("40", "None")] {
                    searching.expressions.push(format!("{subject}.{method}({needle}, {start}, {end})"));
                }
            }
        }
        for (before, after) in [("''", "'-'"), ("'a'", "'@@'"), ("'é'", "'e'"), ("' '", "''"), ("'b'", "'🐍'")] {
            for count in [-1, 0, 1, 3] {
                replacement.expressions.push(format!("{subject}.replace({before}, {after}, {count})"));
            }
        }
        for method in ["lower", "upper", "strip", "lstrip", "rstrip", "isascii", "isspace"] {
            casing.expressions.push(format!("{subject}.{method}()"));
        }
        for chars in ["'abc'", "'🐍 '", "''"] {
            casing.expressions.push(format!("{subject}.strip({chars})"));
        }
        for separator in ["''", "','", "'🐍'"] {
            joined.expressions.push(format!("{separator}.join([{subject}, '', {subject}])"));
            joined.expressions.push(format!("{separator}.join(word for word in [{subject}, 'z'])"));
        }
        joined.expressions.push(format!("{subject}.encode().hex()"));
    }
    searching.expressions.extend([
        "'abc'.startswith(('a', None))".into(),
        "'abc'.endswith(('c', None))".into(),
        "'🍎résumé'.startswith(('🐍', 'ré'), 1)".into(),
        "'🍎résumé'.endswith(('🐍', 'mé'), None, -1)".into(),
    ]);
    for offset in 0..16 {
        for separator in [r"\r\n", r"\r", r"\n", r"\x85", r"\u2028", r"\u2029", "€", "é"] {
            for keep in ["False", "True"] {
                splitting.expressions.push(format!("('x' * {offset} + '{separator}' + 'tail').splitlines({keep})"));
            }
        }
    }
    vec![splitting, searching, replacement, casing, joined]
}

fn standard_library_cases() -> Vec<Group> {
    let mut regex = expressions("re", "import re\n");
    for subject in ["''", "'alpha42'", "'alpha09 beta_3'", "'café 42'", "'FOO123\\nbar456'", "'hello, world!'"] {
        for pattern in [r"\d+", r"[A-Za-z]+", r"\w+", r"\s+", r"\b[a-z]"] {
            regex.expressions.extend([
                format!(r"re.findall(r'{pattern}', {subject})"),
                format!(r"re.sub(r'{pattern}', '*', {subject}, count=2)"),
            ]);
        }
    }

    let mut json = expressions("json", "import json\n");
    for subject in TEXT {
        for ensure_ascii in ["True", "False"] {
            json.expressions.push(format!(
                r"json.dumps({{'name': {subject}, 'ok': True, 'items': [None, -1, {subject}]}}, ensure_ascii={ensure_ascii}, sort_keys=True)",
            ));
        }
        json.expressions.push(format!("json.loads(json.dumps([{subject}, {{'id': 8}}]))"));
    }
    json.expressions.push(r#"json.loads(r'{"id": 1, "id": 2, "text": "\ud83d\udc0d"}')"#.into());

    let mut paths = expressions("pathlib", "from pathlib import Path\n");
    for subject in
        ["/", "a", "/tmp/work/a.txt", "logs/a.b.c", "./cache/.lock", "assets/café.png", "../../reports/raw.data"]
    {
        for attribute in ["name", "suffix", "suffixes", "stem", "parts"] {
            paths.expressions.push(format!("Path('{subject}').{attribute}"));
        }
        paths.expressions.push(format!("str(Path('{subject}') / 'detail.json')"));
    }

    let mut utilities =
        expressions("utilities", "import base64, hashlib, itertools, math\nfrom collections import Counter\n");
    for &subject in TEXT {
        utilities.expressions.extend([
            format!("base64.b64encode({subject}.encode())"),
            format!("base64.urlsafe_b64decode(base64.urlsafe_b64encode({subject}.encode()))"),
            format!("hashlib.sha256({subject}.encode()).hexdigest()"),
            format!("Counter({subject}).most_common(3)"),
        ]);
    }
    for (a, b) in [(0, 0), (39, 24), (1024, 65), (-81, 45), (635, -725), (3_499_490, 7_245_398)] {
        for operation in ["gcd", "lcm"] {
            utilities.expressions.push(format!("math.{operation}({a}, {b})"));
        }
    }
    for width in 0..=4 {
        for operation in ["combinations", "combinations_with_replacement", "permutations"] {
            utilities.expressions.push(format!("list(itertools.{operation}('abc', {width}))"));
        }
        utilities.expressions.push(format!("list(itertools.islice(itertools.count(4, 3), {width}))"));
    }
    vec![regex, json, paths, utilities]
}

#[test]
fn generated_python3_matrix_matches_cpython_without_fallback() {
    let fixture = Fixture::new();
    let mut groups = string_cases();
    groups.extend(standard_library_cases());
    let mut unique = HashSet::new();
    let mut mismatches = Vec::new();
    for group in &groups {
        for (batch_number, batch) in group.expressions.chunks(32).enumerate() {
            let mut source = group.imports.to_owned();
            for (index, expression) in batch.iter().enumerate() {
                assert!(unique.insert(expression), "duplicate case {expression}");
                writeln!(&mut source, "print({index}, repr({expression}))").unwrap();
            }
            let path = fixture.0.join("matrix.py");
            fs::write(&path, source).unwrap();
            let args = [path.to_str().unwrap()];
            let expected = fixture.output(false, false, &args);
            let actual = fixture.output(true, true, &args);
            assert!(expected.status.success(), "{} batch {batch_number}: {expected:?}", group.name);
            if actual.status.success() && actual.stderr == expected.stderr {
                let expected_lines: Vec<_> = expected.stdout.split(|&byte| byte == b'\n').collect();
                let actual_lines: Vec<_> = actual.stdout.split(|&byte| byte == b'\n').collect();
                if expected_lines.len() == actual_lines.len() {
                    for (index, (expected, actual)) in expected_lines.iter().zip(actual_lines).enumerate() {
                        if *expected != actual {
                            mismatches.push(format!(
                                "{}: {} expected {:?}, got {:?}",
                                group.name,
                                batch.get(index).map_or("extra output", String::as_str),
                                String::from_utf8_lossy(expected),
                                String::from_utf8_lossy(actual),
                            ));
                        }
                    }
                    continue;
                }
            }
            // Isolate a failing expression so a fallback cannot hide the other cases.
            let before = mismatches.len();
            for expression in batch {
                let code = format!("{}print(repr({expression}))\n", group.imports);
                let expected = fixture.output(false, false, &["-c", &code]);
                let actual = fixture.output(true, true, &["-c", &code]);
                if expected.status != actual.status
                    || expected.stdout != actual.stdout
                    || expected.stderr != actual.stderr
                {
                    mismatches.push(format!("{}: {expression} expected {expected:?}, got {actual:?}", group.name));
                }
            }
            if mismatches.len() == before {
                mismatches.push(format!(
                    "{} batch {batch_number}: status {}, stderr {:?}, stdout length {} (expected {})",
                    group.name,
                    actual.status,
                    String::from_utf8_lossy(&actual.stderr),
                    actual.stdout.len(),
                    expected.stdout.len(),
                ));
            }
        }
    }
    assert!(unique.len() >= 1_000, "tested {} unique expressions", unique.len());
    let details = mismatches.iter().take(24).cloned().collect::<Vec<_>>().join("\n");
    assert!(mismatches.is_empty(), "{} of {} expressions differed:\n{details}", mismatches.len(), unique.len());
    eprintln!("matched CPython on {} distinct native Python expressions", unique.len());
}

#[test]
fn native_string_argument_errors_match_cpython() {
    let fixture = Fixture::new();
    for expression in [
        "'a'.splitlines(True, False)",
        "'a'.splitlines(True, keepends=False)",
        "'a'.startswith(('z', None))",
        "'a'.endswith(('z', None))",
        "'a'.find('', 1.5)",
    ] {
        let code = format!("try:\n    {expression}\nexcept TypeError as error:\n    print(str(error))\n");
        let args = ["-c", &code];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success());
        assert_ne!(expected.stdout, b"");
        assert_same(expression, &expected, &fixture.output(true, true, &args));
    }
}

#[test]
fn python3_errors_match_cpython() {
    let fixture = Fixture::new();
    for code in [
        "print('begin')\n1 / 0",
        "'a'.index('b')",
        "'a'.split('')",
        "b'\\xff'.decode()",
        "open('/missing/pr-ython-test/missing.txt')",
        "import json; json.loads('{invalid}')",
        "import re; re.compile('(')",
        "import a_pr_python_test_package_that_does_not_exist",
        "def nope(\n",
        "print('never'); __debug__ = 0",
        "if False:\n    __debug__ = 1",
        "def bad(__debug__):\n    pass",
        "if True:\nprint('bad indent')\n",
        "import sys; sys.exit(7)",
    ] {
        let expected = fixture.output(false, false, &["-c", code]);
        let actual = fixture.output(true, false, &["-c", code]);
        assert!(!expected.status.success(), "{code} unexpectedly succeeded");
        assert_same(code, &expected, &actual);
    }
}

/// The programs in the file are syntax errors for `CPython`, or it warns about their syntax.
#[test]
fn invalid_programs_never_run_natively() {
    let fixture = Fixture::new();
    for program in include_str!("fixtures/syntax/invalid.txt").split("%%\n") {
        let output = fixture.output(true, true, &["-c", program]);
        assert!(!output.status.success() && output.stdout.is_empty(), "{program}: {output:?}");
    }
}

/// Once a program has written a file it cannot go to `CPython`, which still answers for the source.
#[test]
fn cpython_checks_sources_that_do_not_run_natively() {
    let fixture = Fixture::new();
    let code = r"import ast
source = 'from os.path import *\nasync def g():\n    await h()\n'
with open('made.py', 'w') as file:
    file.write(source)
ast.parse(source, filename='made.py')
compile(source, 'made.py', 'exec')
print('valid')
";
    let expected = fixture.output(false, false, &["-c", code]);
    assert!(expected.status.success(), "{expected:?}");
    assert_same("sources", &expected, &fixture.output(true, false, &["-c", code]));
}

#[test]
fn common_python3_packages_delegate_before_output() {
    let fixture = Fixture::new();
    let cases = [
        ("decimal", "from decimal import Decimal; print(Decimal('0.1') + Decimal('0.2'))"),
        ("fractions", "from fractions import Fraction; print(Fraction(1, 3) + Fraction(1, 7))"),
        ("gzip", r"import gzip; print(gzip.decompress(gzip.compress(b'line\n')) == b'line\n')"),
        ("urllib", "from urllib.parse import urlsplit; print(urlsplit('https://example.test:8080/a?b=c').port)"),
        ("zipfile", "from zipfile import ZipFile; from io import BytesIO; print(ZipFile(BytesIO(), 'w').namelist())"),
        ("numpy", "import numpy as np; print(np.arange(12).reshape(3, 4).sum(axis=0).tolist())"),
        ("PIL", "from PIL import Image; print(Image.new('RGB', (7, 5), 'navy').getpixel((1, 1)))"),
        ("pandas", "import pandas as pd; print(pd.Series([7, 3, 5]).sort_values().tolist())"),
        ("yaml", "import yaml; print(yaml.safe_load('job: [one, two]')['job'])"),
    ];
    for (module, code) in cases {
        if !fixture.has_package(module) {
            assert!(matches!(module, "numpy" | "PIL" | "pandas" | "yaml"), "required module {module} unavailable");
            eprintln!("optional CPython package {module} unavailable");
            continue;
        }
        let args = ["-c", code];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success(), "{module}: {expected:?}");
        assert_delegates(module, &fixture.output(true, true, &args));
        assert_same(module, &expected, &fixture.output(true, false, &args));
    }
}

#[test]
fn sqlite3_write_and_row_factory_match_cpython() {
    let fixture = Fixture::new();
    let code = r"import sqlite3
import sys
db = sqlite3.connect(sys.argv[1])
db.execute('create table items (id integer primary key, label text, data blob)')
db.executemany('insert into items values (?, ?, ?)', [(1, 'café', b'abc'), (2, None, b'\x00')])
db.commit()
db.close()
db = sqlite3.connect(sys.argv[1])
db.row_factory = sqlite3.Row
rows = db.execute('select * from items where id >= ? order by id', (1,)).fetchall()
print([(row['id'], row['label'], row['data'].hex()) for row in rows])
db.close()
";
    let run =
        |launcher, no_python, path: &Path| fixture.output(launcher, no_python, &["-c", code, path.to_str().unwrap()]);
    let direct_path = fixture.0.join("direct.sqlite");
    let through_path = fixture.0.join("through.sqlite");
    let expected = run(false, false, &direct_path);
    assert!(expected.status.success(), "{expected:?}");
    assert_same("SQLite", &expected, &run(true, true, &through_path));
    // The last field of the header is the version of the SQLite library that wrote the file.
    let without_version = |path| {
        let mut bytes = fs::read(path).unwrap();
        bytes.drain(96..100);
        bytes
    };
    assert_eq!(without_version(direct_path), without_version(through_path));
}

#[test]
fn matplotlib_headless_output_matches_cpython() {
    let fixture = Fixture::new();
    if !fixture.has_package("matplotlib") {
        eprintln!("optional CPython package matplotlib unavailable");
        return;
    }
    let code = r"import matplotlib
matplotlib.use('Agg')
from matplotlib import pyplot as plot
import sys
fig, ax = plot.subplots(figsize=(3, 2), dpi=80)
ax.plot([0, 1, 2], [2, 1, 3], label='series')
ax.scatter([0, 1, 2], [2, 1, 3])
ax.set(xlabel='seconds', ylabel='items')
ax.legend()
fig.savefig(sys.argv[1])
print(matplotlib.get_backend().lower(), len(ax.lines), len(ax.collections))
";
    let run = |launcher, no_python, path: &Path| {
        fixture
            .command(launcher, no_python)
            .env("MPLCONFIGDIR", fixture.0.join("mplconfig"))
            .args(["-c", code, path.to_str().unwrap()])
            .output()
            .unwrap()
    };
    let direct_path = fixture.0.join("direct.png");
    let through_path = fixture.0.join("through.png");
    let expected = run(false, false, &direct_path);
    assert!(expected.status.success(), "{expected:?}");
    assert_delegates("matplotlib Agg", &run(true, true, &through_path));
    assert!(!through_path.exists());
    assert_same("matplotlib Agg", &expected, &run(true, false, &through_path));
    let png = fs::read(direct_path).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(&png[16..24], [240u32.to_be_bytes(), 160u32.to_be_bytes()].concat());
    assert_eq!(png, fs::read(through_path).unwrap());
}

#[test]
fn classes_decorators_and_dataclasses_run_natively() {
    fixtures_match_cpython("classes");
}

#[test]
fn compiled_loops_and_functions_match_cpython() {
    fixtures_match_cpython("native");
}

#[test]
fn interpreter_fast_paths_match_cpython_without_fallback() {
    fixtures_match_cpython("interpreter");
}

fn fixtures_match_cpython(group: &str) {
    let fixture = Fixture::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(group);
    let mut names: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "py"))
        .collect();
    names.sort();
    assert_ne!(names.len(), 0);
    for path in names {
        let args = [path.to_str().unwrap()];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success(), "{path:?}: {expected:?}");
        // No CPython on PATH: any fallback would fail with PRY001.
        assert_same(&path.display().to_string(), &expected, &fixture.output(true, true, &args));
        // Most fixtures are too short for compiling to pay off, so also compile whatever is hot.
        let eager = fixture.command(true, true).env("PR_YTHON_JIT", "eager").args(args).output().unwrap();
        assert_same(&format!("{} compiled eagerly", path.display()), &expected, &eager);
    }
}

#[test]
fn library_modules_match_cpython() {
    fixtures_match_cpython("stdlib");
}

#[test]
fn corpus_regressions_match_cpython() {
    fixtures_match_cpython("regressions");
}

/// Modules that run from the source in `CPython`'s library, which has to be found.
#[test]
fn library_sources_run_natively() {
    let fixture = Fixture::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/library");
    for entry in fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let args = [path.to_str().unwrap()];
        for (name, value) in [("COLUMNS", "100"), ("FORCE_COLOR", "1"), ("LANG", "de_DE.UTF-8")] {
            let expected = fixture.command(false, false).env(name, value).args(args).output().unwrap();
            assert!(expected.status.success(), "{path:?}: {expected:?}");
            let mut command = fixture.command(true, false);
            // Only CPython knows its `sys.executable` on macOS.
            if !(cfg!(target_os = "macos") && path.ends_with("launcher.py")) {
                command.arg("--native");
            }
            let native = command.env(name, value).args(args).output().unwrap();
            assert_same(&format!("{} with {name}={value}", path.display()), &expected, &native);
        }
    }
}

/// Packages that pr-ython runs itself once it has found the version it knows, each with a
/// directory of fixtures.
#[test]
fn installed_packages_run_natively() {
    let fixture = Fixture::new();
    for (package, directory) in [("PIL", "pillow")] {
        if !fixture.has_package(package) {
            eprintln!("skipped: {package} is not installed");
            continue;
        }
        for entry in fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(directory)).unwrap()
        {
            let path = entry.unwrap().path();
            let args = [path.to_str().unwrap()];
            let expected = fixture.output(false, false, &args);
            assert!(expected.status.success(), "{path:?}: {expected:?}");
            for jit in ["", "eager"] {
                let mut command = fixture.command(true, false);
                let native = command.env("PR_YTHON_JIT", jit).arg("--native").args(args).output().unwrap();
                assert_same(&format!("{} {jit}", path.display()), &expected, &native);
            }
        }
    }
}

/// Python files next to the program, or in a directory it adds to `sys.path`.
#[test]
fn local_modules_match_cpython() {
    let fixture = Fixture::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/imports");
    let run = |launcher: bool, jit: &str, args: &[&str]| {
        let mut command = fixture.command(launcher, launcher);
        command.env("PYTHONDONTWRITEBYTECODE", "1");
        if launcher {
            command.env_remove("PYTHONDONTWRITEBYTECODE").env("PR_YTHON_JIT", jit).arg("--native");
        }
        command.args(args).current_dir(&dir).output().unwrap()
    };
    for args in [
        ["main.py"].as_slice(),
        &["./main.py"],
        &["-c", "import units; print(units.__file__, units.TABLE)"],
        &["-c", "import first; print(first.both(), first.second.both(), first)"],
        &["-c", "from units import scale as s, FACTOR\nprint(s(FACTOR))"],
        &["-c", "import os, sys\nsys.path.insert(0, 'extra/')\nimport helper\nprint(helper.__file__, 'x' in sys.path)"],
        &["-c", "import os, sys\nsys.path.insert(1, os.getcwd() + '/extra')\nfrom helper import HERE\nprint(HERE)"],
        &["-c", "def f():\n    import units\n    return units.scale(2)\nprint(f(), f())"],
        &["-c", "print(__import__('units').scale(5))"],
        &["-c", "try:\n    import broken\nexcept ZeroDivisionError:\n    print('caught')"],
        // Packages.
        &["-c", "import shapes; print(shapes.describe('xx'), shapes.VERSION, shapes.tools.numbers.TWO, shapes)"],
        &["-c", "import shapes.circle\nprint(shapes.circle.Circle(2).radius, shapes.circle.module_of_area())"],
        &["-c", "import shapes.area as a, shapes.tools.numbers as n\nprint(a('four'), n.total(5000), n)"],
        &["-c", "from shapes import area, circle, tools\nprint(area('ab'), circle.NAME, circle, tools.double(4))"],
        &["-c", "from shapes.tools.deep import up\nprint(up.all_of_it())"],
        &["-c", "from shapes.tools.deep.up import all_of_it as f, numbers\nprint(f(), numbers.total(3))"],
        &["-c", "import shapes.tools.deep.side as side\nprint(side.other(), side.up.all_of_it())"],
        &[
            "-c",
            "try:\n    import shapes.failing\nexcept ValueError as e:\n    print(e)\nimport shapes\nprint(hasattr(shapes, 'failing'), hasattr(shapes, 'circle'))",
        ],
        &[
            "-c",
            "def f():\n    from shapes.tools import deep, numbers\n    import shapes.tools.deep.up\n    return deep.__name__, numbers.total(10), shapes.tools.deep.up.all_of_it()\nprint(f(), f())",
        ],
        &["-c", "print(__import__('shapes.tools.numbers').VERSION)"],
        &["-c", "try:\n    from shapes.tools import nothing\nexcept ImportError as e:\n    print(type(e).__name__)"],
        &[
            "-c",
            "import sys\nsys.path.insert(0, 'shapes')\nfrom tools.numbers import total\nimport tools.deep\nprint(total(4), tools.deep)",
        ],
    ] {
        let expected = run(false, "", args);
        assert!(expected.status.success(), "{args:?}: {expected:?}");
        for jit in ["", "eager"] {
            assert_same(&args.join(" "), &expected, &run(true, jit, args));
        }
    }
    // What cannot be sure to match goes to CPython before anything happens.
    for code in [
        "import os, sys\nos.mkdir('never')\nsys.path.insert(0, 'extra')\nimport helper",
        "import sys\nsys.path.append('extra')\nimport helper",
        "import sys\nprint(sys.path)",
        "import sys\nprint(sys.path[0])",
        "import units\nunits.FACTOR = 2",
        "import units\nprint(units.__dict__)",
        "import missing",
        "import sys\nsys.path.insert(0, 'extra')\nimport missing",
        "import os\nos.mkdir('never')\nimport plain_dir.inside",
        "import os\nos.mkdir('never')\nfrom shapes import circle\ncircle.NAME = 3",
        "import os\nos.mkdir('never')\nimport shapes.tools\nshapes.tools.numbers.TWO = 5",
        "import os\nos.mkdir('never')\nimport shapes.circle.inner",
        "from . import shapes",
    ] {
        let output = run(true, "", &["-c", code]);
        assert!(String::from_utf8_lossy(&output.stderr).contains("PRY006"), "{code}: {output:?}");
        assert!(!dir.join("never").exists(), "{code}");
    }
}

/// The tree tests/fixtures/filesystem expects: unwritable and unreadable entries for the error
/// paths, then a symlink, modes and timestamps for what copies keep.
const FILESYSTEM_TREE: &str = "
mkdir ro srcdir locked locked/sub mixed
echo hi > src.txt; echo x > srcdir/f; touch locked/a locked/sub/b
echo m > mixed/ok; echo s > mixed/secret
chmod 555 locked/sub ro; chmod 000 mixed/secret
chmod 640 src.txt; touch -d 2023-11-14T22:13:20.987654321 src.txt
ln -s f srcdir/link; mkdir -p srcdir/sub/deep; printf deep > srcdir/sub/deep/x
chmod 750 srcdir/sub; touch -d 2022-04-15T05:20:00.000000001 srcdir/sub
";

/// shutil, os and pathlib file operations: their results, and their error messages and
/// exception attributes on unwritable, unreadable, missing and conflicting paths.
#[test]
fn filesystem_operations_match_cpython() {
    let fixture = Fixture::new();
    let root = fixture.command(false, false).args(["-c", "import os; print(os.getuid() == 0)"]).output().unwrap();
    if root.stdout == b"True\n" {
        // Permissions do not stop root, so the error paths cannot be reached.
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/filesystem");
    let run = |launcher: bool, script: &str, name: &str| {
        let tree = fixture.0.join(name);
        fs::create_dir(&tree).unwrap();
        let made = Command::new("sh").args(["-c", FILESYSTEM_TREE]).current_dir(&tree).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        let mut command = fixture.command(launcher, launcher);
        if launcher {
            command.arg("--native");
        }
        let output = command.arg(dir.join(script)).current_dir(&tree).output().unwrap();
        // Leave the tree removable.
        Command::new("chmod").args(["-R", "u+rwx"]).arg(&tree).status().unwrap();
        output
    };
    for script in ["errors.py", "results.py", "moved_links.py", "common_paths.py"] {
        let expected = run(false, script, &format!("cpython-{script}"));
        assert!(expected.status.success(), "{script}: {expected:?}");
        assert_same(script, &expected, &run(true, script, &format!("native-{script}")));
    }
}

#[test]
fn text_file_reductions_match_cpython_without_handoff() {
    let fixture = Fixture::new();
    fs::write(fixture.0.join("lines"), "αfirst\r\nhit\rmiss\nhit 😀\r\nlast").unwrap();
    // Split a UTF-8 character at the lazy reader's initial 64 KiB boundary.
    let big = "x".repeat(65_535) + "😀\r\n" + &"hit\r\n".repeat(20_000);
    fs::write(fixture.0.join("large"), big).unwrap();
    let code = r#"
for newline in (None, "", "\n"):
    with open("lines", newline=newline) as f:
        print(f.read(1), sum(2 for line in f if "hit" in line), repr(f.read()))
    with open("lines", newline=newline) as f:
        it = iter(f)
        print(repr(next(it)), sum(1 for line in it if "hit" not in line), next(it, None))
    with open("lines", newline=newline) as f:
        print(sum((1 for line in f if line.startswith("hit")), 2**63 - 1), repr(f.readline()))
    with open("lines", newline=newline) as f:
        print(sum(1 for line in f if line.endswith("\r\n")))
with open("large") as f:
    print(sum(1 for line in f if "😀" in line), repr(f.read()))
try:
    print(sum(1 for line in f if "hit" in line))
except ValueError as e:
    print(str(e))
with open("lines", "rb") as f:
    try:
        print(sum(1 for line in f if "hit" in line))
    except TypeError as e:
        print(str(e), f.readline())
"#;
    let expected = fixture.output(false, false, &["-c", code]);
    assert!(expected.status.success(), "{expected:?}");
    assert_same(code, &expected, &fixture.output(true, true, &["-c", code]));
}

/// Containers compare by identity first even when the value is not equal to itself.
#[test]
fn nan_identity_in_containers_matches_cpython_without_fallback() {
    let fixture = Fixture::new();
    for code in [
        "x = float('nan'); print(x in [x], [x] == [x], (x,) == (x,), [x].count(x))",
        "x = float('nan'); y = x * 1; d = {x: 1}; d[x] = 2; print(len(d), x in d, y in d)",
        "x = float('nan'); s = {x}; s.add(x); print(len(s))",
        "x = float('nan'); print({1: x} == {1: x}, (1, x) in {1: x}.items(), x in iter([x]))",
        "x = float('nan'); L = [x]; L.remove(x); print(L, [[x]] == [[x]])",
        "x = float('nan'); print(x == x, x != x, [x][0] == x, [x], 1.0 in [x, 1.0])",
    ] {
        assert_same(code, &fixture.output(false, false, &["-c", code]), &fixture.output(true, true, &["-c", code]));
    }
}

/// Unreproducible results must hand off to `CPython` before printing anything.
#[test]
fn unreproducible_results_fall_back_to_cpython() {
    let fixture = Fixture::new();
    for code in [
        // CPython 3.15.3 reworded these errors.
        "x = {1: 2}; x *= 'a'",
        "x = {1}; x *= [1]",
        "x = range(2); x *= (1,)",
        "class P: pass\nx = P(); x *= 'a'",
        "import collections; x = collections.Counter(); x *= b'a'",
        // A dataclass's methods go before those its class inherits, and are inherited themselves.
        "from dataclasses import dataclass\n@dataclass\nclass A:\n    x: int\nclass B(A): pass\nprint(B(1), B(1) == B(1))",
        "from dataclasses import dataclass\nclass A:\n    def __init__(self): pass\n@dataclass\nclass B(A):\n    x: int\nprint(B(1))",
        "from dataclasses import dataclass\nclass A:\n    def __eq__(self, o): return 5\n@dataclass\nclass B(A):\n    x: int\nprint(B(1) == B(1))",
        // Patterns the regex crates read differently, or accept although CPython does not.
        "import re; print(re.findall(r'(a*)+', 'aab'))",
        r"import re; print(re.findall(r'\w', '\u0345', re.I))",
        r"import re; print(re.findall(r'(?i)\b', '\u0345'))",
        "import re; print(re.findall(r'((?!x))*', 'ab'))",
        "import re; print(re.findall(r'(?i)(a)\\1', 'aA'))",
        "import re; re.search(r'(a\\1)', 'aa')",
        "import re; re.search(r'(?<=a|bc)x', 'ax')",
        "import re; re.search(r'a{2}{3}', 'aa')",
        "import re; re.search(r'(?P<q>a)(?P<q>b)', 'ab')",
        "import re; re.search(r'(?P<1a>a)', 'ab')",
        "import re; re.search(r'(?<name>a)', 'ab')",
    ] {
        let expected = fixture.output(false, false, &["-c", code]);
        assert_same(code, &expected, &fixture.output(true, false, &["-c", code]));
        assert_delegates(code, &fixture.output(true, true, &["-c", code]));
    }
    // CPython's order for these depends on addresses, so only the hand-off is checked.
    for code in ["print({len, 1})", "print({1.5, print, 3})", "print(sorted({str, 2}, key=str), {str, 2})"] {
        assert_delegates(code, &fixture.output(true, true, &["-c", code]));
    }
}

#[test]
fn file_errors_match_cpython_without_handoff() {
    let fixture = Fixture::new();
    let path = fixture.0.join("fail.py");
    let file = path.to_str().unwrap();
    for code in [
        "print('before')\nprint([][0])",
        "x = {}['missing']",
        "v = 0\nx = 1 / v / 2",
        "n = (int('bad'))",
        "n = int(float('nan'))",
        "x = (float(2**1024) + 1)",
        "n = 1\nn |= 0.5",
        "d = {}\nd[str(1)] = (1.5 ^ 3)",
        "print((2**64) % 0)",
    ] {
        fs::write(&path, code).unwrap();
        let expected = fixture.output(false, false, &[file]);
        assert!(!expected.status.success(), "{code}");
        assert_same(code, &expected, &fixture.output(true, true, &[file]));
    }
    // Multiple possible source spans must still delegate before printing.
    fs::write(&path, "print('before')\na = []\nprint(a[0], a[1])").unwrap();
    assert_delegates("ambiguous index error", &fixture.output(true, true, &[file]));
    assert_same("ambiguous index error", &fixture.output(false, false, &[file]), &fixture.output(true, false, &[file]));
}

/// Programs that `tool` generates and what `CPython` makes of each, checked through the launcher.
/// `PR_YTHON_FUZZ_SEED` and `PR_YTHON_FUZZ_COUNT` choose others, to soak.
fn generated(fixture: &Fixture, tool: &str, count: usize) -> (String, Vec<(PathBuf, Output)>) {
    let seed = env::var("PR_YTHON_FUZZ_SEED").unwrap_or_else(|_| "0".into());
    let count: usize = env::var("PR_YTHON_FUZZ_COUNT").map_or(count, |n| n.parse().unwrap());
    let dir = fixture.0.join("fuzz");
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("tools").join(tool);
    let made = fixture.output(
        false,
        false,
        &[tool.to_str().unwrap(), dir.to_str().unwrap(), "--seed", &seed, "--count", &count.to_string()],
    );
    assert!(made.status.success(), "{made:?}");
    let mut programs: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    programs.sort();
    assert_eq!(programs.len(), count);
    let programs = programs.into_iter().map(|path| {
        let name = path.to_str().unwrap();
        let expected = fixture.capped("python3", &[name]);
        assert_same(name, &expected, &fixture.capped(BIN, &["--as", "python3", name]));
        (path, expected)
    });
    (seed, programs.collect())
}

/// Every generated script must match `CPython` through the launcher, including scripts that
/// need a handoff. Also require native parity and a minimum number of native runs.
#[test]
fn generated_programs_match_cpython() {
    let fixture = Fixture::new();
    let (seed, programs) = generated(&fixture, "fuzz.py", 1000);
    let count = programs.len();
    let mut native = 0;
    for (index, (path, expected)) in programs.iter().enumerate() {
        let path = path.to_str().unwrap();
        let actual = fixture.capped(BIN, &["--native", path]);
        if actual.stderr.starts_with(b"error[PRY006]") {
            let reason = String::from_utf8_lossy(&actual.stderr);
            // Which programs these are depends on nothing but the rounding of their sums.
            let expected = reason.contains("CPython releases round differently");
            assert!(seed != "0" || index >= 1000 || expected, "{path}: native regression: {reason}");
            assert!(actual.stdout.is_empty(), "{path}: output before declining");
            continue;
        }
        native += 1;
        assert_same(path, expected, &actual);
    }
    eprintln!("{native} of {count} generated programs ran natively and matched CPython");
    assert!(native * 2 >= count, "only {native} of {count} generated programs ran natively");
}

/// Checks what `tool` generates, of which at least `percent` must run natively.
fn mostly_native(tool: &str, count: usize, percent: usize) {
    let fixture = Fixture::new();
    let (_, programs) = generated(&fixture, tool, count);
    let count = programs.len();
    let mut native = 0_usize;
    for (path, expected) in &programs {
        let path = path.to_str().unwrap();
        let actual = fixture.capped(BIN, &["--native", path]);
        if !actual.stderr.starts_with(b"error[PRY006]") {
            native = native.saturating_add(1);
            assert_same(path, expected, &actual);
        }
    }
    assert!(
        native.saturating_mul(100) >= count.saturating_mul(percent),
        "only {native} of {count} generated programs ran natively"
    );
}

/// Calls of every shape, right and wrong, with classes, operators and short generators.
#[test]
fn generated_object_programs_match_cpython() {
    mostly_native("fuzz_objects.py", 200, 90);
}

/// Loops over text that hold single characters, the empty string and `None` in variables.
#[test]
fn generated_text_programs_match_cpython() {
    mostly_native("fuzz_text.py", 200, 70);
}

/// Generators that yield inside loops, `try` and `with` and leave them in every way.
#[test]
fn generated_generators_match_cpython() {
    mostly_native("fuzz_generators.py", 300, 65);
}

/// Patterns that nearly match, nested in each other.
#[test]
fn generated_matches_match_cpython() {
    mostly_native("fuzz_match.py", 200, 90);
}

/// `python3 - <<EOF` and `cmd | python3` read the program from stdin. pr-ython runs such programs
/// natively; when it hands off, `CPython` must get the same stdin back: a rewound regular file, or
/// a pipe with the same bytes, with no extra child process left behind.
#[test]
fn stdin_programs_match_cpython_and_survive_handoff() {
    let fixture = Fixture::new();
    let inspect = "import sys, os, stat\nmode = os.fstat(0).st_mode\nprint(sys.argv, repr(sys.stdin.read()), \
                   sys.stdin.seekable(), stat.S_ISFIFO(mode), stat.S_ISREG(mode))\n\
                   try:\n    os.wait()\nexcept ChildProcessError as e:\n    print('no children:', e)\n";
    let programs = [
        ("native", "import json, sys\nprint(json.dumps({'argv': sys.argv, 'n': sum(range(10))}))\n".to_owned()),
        ("handoff", format!("import sysconfig\n{inspect}")),
        ("large handoff", format!("import sysconfig\n{}{inspect}", "# padding to pass the pipe size\n".repeat(2000))),
        ("error", "print('before')\nimport json\njson.loads('{bad')\n".to_owned()),
    ];
    for (label, program) in &programs {
        let path = fixture.0.join("program.py");
        fs::write(&path, program).unwrap();
        for args in [&["-", "a"][..], &[][..]] {
            let run = |launcher: bool, from_file: bool| {
                let mut command = fixture.command(launcher, false);
                command.args(args);
                if from_file {
                    command.stdin(fs::File::open(&path).unwrap()).output().unwrap()
                } else {
                    let mut child = command
                        .stdin(std::process::Stdio::piped())
                        .stdout(std::process::Stdio::piped())
                        .stderr(std::process::Stdio::piped())
                        .spawn()
                        .unwrap();
                    std::io::Write::write_all(&mut child.stdin.take().unwrap(), program.as_bytes()).unwrap();
                    child.wait_with_output().unwrap()
                }
            };
            for from_file in [false, true] {
                let label = format!("{label} {args:?} from_file={from_file}");
                assert_same(&label, &run(false, from_file), &run(true, from_file));
            }
        }
    }
}

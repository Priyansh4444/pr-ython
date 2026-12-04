//! Exercises ordinary python3 entry points against the installed CPython.

use std::collections::HashSet;
use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_pr-ython");
static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let index = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "pr-ython-differential-{}-{index}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("empty-path")).unwrap();
        Self(path)
    }

    fn command(&self, launcher: bool, no_python: bool) -> Command {
        let mut command = Command::new(if launcher { BIN } else { "python3" });
        for (name, _) in env::vars_os() {
            let name_bytes = name.as_encoded_bytes();
            if name_bytes.starts_with(b"PYTHON")
                || name_bytes.starts_with(b"PR_YTHON")
                || matches!(
                    name.to_str(),
                    Some("FASTPYTHON_DISABLE" | "VIRTUAL_ENV" | "CONDA_PREFIX" | "BASH_ENV")
                )
            {
                command.env_remove(name);
            }
        }
        command.current_dir(&self.0);
        if launcher {
            command.args(["--as", "python3"]);
        }
        if no_python {
            command.env("PATH", self.0.join("empty-path"));
        }
        command
    }

    fn output(&self, launcher: bool, no_python: bool, args: &[&str]) -> Output {
        self.command(launcher, no_python)
            .args(args)
            .output()
            .unwrap()
    }

    fn has_package(&self, name: &str) -> bool {
        self.output(
            false,
            false,
            &[
                "-c",
                "import importlib.util, sys; sys.exit(importlib.util.find_spec(sys.argv[1]) is None)",
                name,
            ],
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

fn assert_delegates(label: &str, without_python: Output) {
    assert_eq!(
        without_python.status.code(),
        Some(127),
        "{label}: {without_python:?}"
    );
    assert!(
        without_python.stdout.is_empty(),
        "{label}: code ran before fallback"
    );
    assert!(
        without_python.stderr.starts_with(b"error[PRY001]"),
        "{label}: {without_python:?}"
    );
}

struct Group {
    name: &'static str,
    imports: &'static str,
    expressions: Vec<String>,
}

fn expressions(name: &'static str, imports: &'static str) -> Group {
    Group {
        name,
        imports,
        expressions: Vec::new(),
    }
}

const TEXT: &[&str] = &[
    r#"''"#,
    r#"'alpha'"#,
    r#"' a B  c '"#,
    r#"'a,b,,c,'"#,
    r#"'\t \nb \r\n'"#,
    r#"'  '"#,
    r#"'\x1cA\x1fB\x1ec'"#,
    r#"'café LÉON'"#,
    r#"'ÉTÉ 🐍 café '"#,
    r#"'世界，世界'"#,
    r#"'\u00a0hi\u2003world\u202f'"#,
    r#"'naïve\u2028κόσμος\x85sí'"#,
    r#"'α\r\nß\r💡\n'"#,
    r#"'a\x00a\x00b'"#,
    r#"'"a" \''"#,
    r#"'MiXeD-ASCII-123'"#,
    r#"'ΣΟΣİßéK'"#,
    r#"'e\u0301 é'"#,
];

fn string_cases() -> Vec<Group> {
    let mut splitting = expressions("split", "");
    let mut searching = expressions("search", "");
    let mut replacement = expressions("replace", "");
    let mut casing = expressions("case and trim", "");
    let mut joined = expressions("join and encoding", "");
    for &subject in TEXT {
        for method in ["split", "rsplit"] {
            for separator in ["None", "','", "' '", "'a'", "'é'", "'💡'", r#"'\r\n'"#] {
                for width in [-2, 0, 1, 3] {
                    splitting
                        .expressions
                        .push(format!("{subject}.{method}({separator}, {width})"));
                }
            }
        }
        for keep in ["False", "True"] {
            splitting
                .expressions
                .push(format!("{subject}.splitlines(keepends={keep})"));
        }
        for method in ["find", "rfind", "count", "startswith", "endswith"] {
            for needle in ["''", "'a'", "'é'", r#"'\x00'"#] {
                for (start, end) in [("-7", "4"), ("0", "None"), ("1", "-1"), ("40", "None")] {
                    searching
                        .expressions
                        .push(format!("{subject}.{method}({needle}, {start}, {end})"));
                }
            }
        }
        for (before, after) in [
            ("''", "'-'"),
            ("'a'", "'@@'"),
            ("'é'", "'e'"),
            ("' '", "''"),
            ("'b'", "'🐍'"),
        ] {
            for count in [-1, 0, 1, 3] {
                replacement
                    .expressions
                    .push(format!("{subject}.replace({before}, {after}, {count})"));
            }
        }
        for method in [
            "lower", "upper", "strip", "lstrip", "rstrip", "isascii", "isspace",
        ] {
            casing.expressions.push(format!("{subject}.{method}()"));
        }
        for chars in ["'abc'", "'🐍 '", "''"] {
            casing.expressions.push(format!("{subject}.strip({chars})"));
        }
        for separator in ["''", "','", "'🐍'"] {
            joined
                .expressions
                .push(format!("{separator}.join([{subject}, '', {subject}])"));
            joined.expressions.push(format!(
                "{separator}.join(word for word in [{subject}, 'z'])"
            ));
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
        for separator in [
            r"\r\n", r"\r", r"\n", r"\x85", r"\u2028", r"\u2029", "€", "é",
        ] {
            for keep in ["False", "True"] {
                splitting.expressions.push(format!(
                    "('x' * {offset} + '{separator}' + 'tail').splitlines({keep})"
                ));
            }
        }
    }
    vec![splitting, searching, replacement, casing, joined]
}

fn standard_library_cases() -> Vec<Group> {
    let mut regex = expressions("re", "import re\n");
    for subject in [
        "''",
        "'alpha42'",
        "'alpha09 beta_3'",
        "'café 42'",
        "'FOO123\\nbar456'",
        "'hello, world!'",
    ] {
        for pattern in [r"\d+", r"[A-Za-z]+", r"\w+", r"\s+", r"\b[a-z]"] {
            regex.expressions.extend([
                format!(r#"re.findall(r'{pattern}', {subject})"#),
                format!(r#"re.sub(r'{pattern}', '*', {subject}, count=2)"#),
            ]);
        }
    }

    let mut json = expressions("json", "import json\n");
    for subject in TEXT {
        for ensure_ascii in ["True", "False"] {
            json.expressions.push(format!(
                r#"json.dumps({{'name': {subject}, 'ok': True, 'items': [None, -1, {subject}]}}, ensure_ascii={ensure_ascii}, sort_keys=True)"#,
            ));
        }
        json.expressions
            .push(format!("json.loads(json.dumps([{subject}, {{'id': 8}}]))"));
    }
    json.expressions
        .push(r#"json.loads(r'{"id": 1, "id": 2, "text": "\ud83d\udc0d"}')"#.into());

    let mut paths = expressions("pathlib", "from pathlib import Path\n");
    for subject in [
        "/",
        "a",
        "/tmp/work/a.txt",
        "logs/a.b.c",
        "./cache/.lock",
        "assets/café.png",
        "../../reports/raw.data",
    ] {
        for attribute in ["name", "suffix", "suffixes", "stem", "parts"] {
            paths
                .expressions
                .push(format!("Path('{subject}').{attribute}"));
        }
        paths
            .expressions
            .push(format!("str(Path('{subject}') / 'detail.json')"));
    }

    let mut utilities = expressions(
        "utilities",
        "import base64, hashlib, itertools, math\nfrom collections import Counter\n",
    );
    for &subject in TEXT {
        utilities.expressions.extend([
            format!("base64.b64encode({subject}.encode())"),
            format!("base64.urlsafe_b64decode(base64.urlsafe_b64encode({subject}.encode()))"),
            format!("hashlib.sha256({subject}.encode()).hexdigest()"),
            format!("Counter({subject}).most_common(3)"),
        ]);
    }
    for (a, b) in [
        (0, 0),
        (39, 24),
        (1024, 65),
        (-81, 45),
        (635, -725),
        (3_499_490, 7_245_398),
    ] {
        for operation in ["gcd", "lcm"] {
            utilities
                .expressions
                .push(format!("math.{operation}({a}, {b})"));
        }
    }
    for width in 0..=4 {
        for operation in [
            "combinations",
            "combinations_with_replacement",
            "permutations",
        ] {
            utilities
                .expressions
                .push(format!("list(itertools.{operation}('abc', {width}))"));
        }
        utilities.expressions.push(format!(
            "list(itertools.islice(itertools.count(4, 3), {width}))"
        ));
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
            assert!(
                expected.status.success(),
                "{} batch {batch_number}: {expected:?}",
                group.name
            );
            if actual.status.success() && actual.stderr == expected.stderr {
                let expected_lines: Vec<_> = expected.stdout.split(|&byte| byte == b'\n').collect();
                let actual_lines: Vec<_> = actual.stdout.split(|&byte| byte == b'\n').collect();
                if expected_lines.len() == actual_lines.len() {
                    for (index, (expected, actual)) in
                        expected_lines.iter().zip(actual_lines).enumerate()
                    {
                        if *expected != actual {
                            mismatches.push(format!(
                                "{}: {} expected {:?}, got {:?}",
                                group.name,
                                batch
                                    .get(index)
                                    .map(String::as_str)
                                    .unwrap_or("extra output"),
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
                    mismatches.push(format!(
                        "{}: {expression} expected {expected:?}, got {actual:?}",
                        group.name
                    ));
                }
            }
            if mismatches.len() == before {
                mismatches.push(format!(
                    "{} batch {batch_number}: status {}, stderr {:?}, stdout length {} (expected {})",
                    group.name, actual.status, String::from_utf8_lossy(&actual.stderr),
                    actual.stdout.len(), expected.stdout.len(),
                ));
            }
        }
    }
    assert!(
        unique.len() >= 1_000,
        "tested {} unique expressions",
        unique.len()
    );
    let details = mismatches
        .iter()
        .take(24)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        mismatches.is_empty(),
        "{} of {} expressions differed:\n{details}",
        mismatches.len(),
        unique.len(),
    );
    eprintln!(
        "matched CPython on {} distinct native Python expressions",
        unique.len()
    );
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
        let code =
            format!("try:\n    {expression}\nexcept TypeError as error:\n    print(str(error))\n");
        let args = ["-c", &code];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success());
        assert!(!expected.stdout.is_empty());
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
        "if True:\nprint('bad indent')\n",
        "import sys; sys.exit(7)",
    ] {
        let expected = fixture.output(false, false, &["-c", code]);
        let actual = fixture.output(true, false, &["-c", code]);
        assert!(!expected.status.success(), "{code} unexpectedly succeeded");
        assert_same(code, &expected, &actual);
    }
}

#[test]
fn common_python3_packages_delegate_before_output() {
    let fixture = Fixture::new();
    let cases = [
        (
            "csv",
            "import csv; print(list(csv.reader(['id,label', '1,\"a,b\"'])))",
        ),
        (
            "datetime",
            "from datetime import date; print((date(2024, 3, 1) - date(2024, 2, 28)).days)",
        ),
        (
            "decimal",
            "from decimal import Decimal; print(Decimal('0.1') + Decimal('0.2'))",
        ),
        (
            "fractions",
            "from fractions import Fraction; print(Fraction(1, 3) + Fraction(1, 7))",
        ),
        (
            "gzip",
            r#"import gzip; print(gzip.decompress(gzip.compress(b'line\n')) == b'line\n')"#,
        ),
        (
            "shlex",
            r#"import shlex; print(shlex.split('printf "a b"'))"#,
        ),
        (
            "tomllib",
            "import tomllib; print(tomllib.loads('[db]\\nport=5432')['db']['port'])",
        ),
        (
            "urllib",
            "from urllib.parse import urlsplit; print(urlsplit('https://example.test:8080/a?b=c').port)",
        ),
        (
            "zipfile",
            "from zipfile import ZipFile; from io import BytesIO; print(ZipFile(BytesIO(), 'w').namelist())",
        ),
        (
            "numpy",
            "import numpy as np; print(np.arange(12).reshape(3, 4).sum(axis=0).tolist())",
        ),
        (
            "PIL",
            "from PIL import Image; print(Image.new('RGB', (7, 5), 'navy').getpixel((1, 1)))",
        ),
        (
            "pandas",
            "import pandas as pd; print(pd.Series([7, 3, 5]).sort_values().tolist())",
        ),
        (
            "yaml",
            "import yaml; print(yaml.safe_load('job: [one, two]')['job'])",
        ),
    ];
    for (module, code) in cases {
        if !fixture.has_package(module) {
            assert!(
                matches!(module, "numpy" | "PIL" | "pandas" | "yaml"),
                "required module {module} unavailable"
            );
            eprintln!("optional CPython package {module} unavailable");
            continue;
        }
        let args = ["-c", code];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success(), "{module}: {expected:?}");
        assert_delegates(module, fixture.output(true, true, &args));
        assert_same(module, &expected, &fixture.output(true, false, &args));
    }
}

#[test]
fn sqlite3_write_and_row_factory_match_cpython() {
    let fixture = Fixture::new();
    let code = r#"import sqlite3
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
"#;
    let run = |launcher, no_python, path: &Path| {
        fixture.output(launcher, no_python, &["-c", code, path.to_str().unwrap()])
    };
    let direct_path = fixture.0.join("direct.sqlite");
    let through_path = fixture.0.join("through.sqlite");
    let expected = run(false, false, &direct_path);
    assert!(expected.status.success(), "{expected:?}");
    assert_delegates("sqlite3 on-disk writes", run(true, true, &through_path));
    assert!(!through_path.exists());
    assert_same("SQLite", &expected, &run(true, false, &through_path));
    assert_eq!(
        fs::read(direct_path).unwrap(),
        fs::read(through_path).unwrap()
    );
}

#[test]
fn sqlite3_immutable_reports_run_without_cpython() {
    let fixture = Fixture::new();
    let db = fixture.0.join("frozen café # %?.sqlite");
    let setup = r#"import sqlite3, sys
with sqlite3.connect(sys.argv[1]) as db:
    db.execute('CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT, data BLOB)')
    db.executemany('INSERT INTO items VALUES (?, ?, ?)', [(1, 'one', b'ab'), (2, 'café', b'\x00'), (3, None, None)])
"#;
    assert!(
        fixture
            .output(false, false, &["-c", setup, db.to_str().unwrap()])
            .status
            .success()
    );
    let encoded = fixture.output(
        false,
        false,
        &[
            "-c",
            "import sys; from pathlib import Path; print(Path(sys.argv[1]).as_uri())",
            db.to_str().unwrap(),
        ],
    );
    assert!(encoded.status.success(), "{encoded:?}");
    let base_uri = std::str::from_utf8(&encoded.stdout).unwrap().trim();
    let uri = format!("{base_uri}?mode=ro&immutable=1");
    let before = fs::read(&db).unwrap();
    let script = r#"import sqlite3, sys
db = sqlite3.connect(sys.argv[1], uri=True)
print(db.execute('SELECT count(*) FROM items').fetchone()[0])
print(db.execute('SELECT id, name, data FROM items WHERE id = ? ORDER BY id', (2,)).fetchall())
db.close()
"#;
    let args = ["-c", script, &uri];
    let expected = fixture.output(false, false, &args);
    assert!(expected.status.success(), "{expected:?}");
    assert_same(
        "immutable SQLite report",
        &expected,
        &fixture.output(true, true, &args),
    );
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(!db.with_extension("sqlite-wal").exists());
    assert!(!db.with_extension("sqlite-shm").exists());

    let context_report = r#"import sqlite3, sys
from pathlib import Path
with sqlite3.connect(Path(sys.argv[1]).as_uri() + '?mode=ro&immutable=1', uri=True) as db:
    cur = db.cursor()
    cur.execute('SELECT id, name FROM items WHERE id = ?', (2,))
    print(cur.fetchone())
"#;
    let args = ["-c", context_report, db.to_str().unwrap()];
    let expected = fixture.output(false, false, &args);
    assert!(expected.status.success(), "{expected:?}");
    assert_same(
        "SQLite Path URI and context manager",
        &expected,
        &fixture.output(true, true, &args),
    );

    let readonly = format!("{base_uri}?mode=ro");
    assert_delegates(
        "ordinary SQLite read-only connection",
        fixture.output(true, true, &["-c", script, &readonly]),
    );
    let fail_after_print = script.replace("FROM items WHERE", "FROM missing WHERE");
    let args = ["-c", &fail_after_print, &uri];
    let expected = fixture.output(false, false, &args);
    assert!(!expected.status.success());
    assert_eq!(expected.stdout, b"3\n");
    assert_delegates(
        "SQLite error after buffered output",
        fixture.output(true, true, &args),
    );
    assert_same(
        "SQLite error after buffered output",
        &expected,
        &fixture.output(true, false, &args),
    );

    let wal_setup = "import sqlite3, sys\nwith sqlite3.connect(sys.argv[1]) as db:\n    db.execute('PRAGMA journal_mode=WAL').fetchone()";
    assert!(
        fixture
            .output(false, false, &["-c", wal_setup, db.to_str().unwrap()])
            .status
            .success()
    );
    let args = ["-c", script, &uri];
    let expected = fixture.output(false, false, &args);
    assert!(expected.status.success(), "{expected:?}");
    assert_delegates("SQLite WAL database", fixture.output(true, true, &args));
    assert_same(
        "SQLite WAL database",
        &expected,
        &fixture.output(true, false, &args),
    );
}

#[test]
fn sqlite3_private_reports_denied_external_effects_before_fallback() {
    let fixture = Fixture::new();
    let pure_sql = r#"from sqlite3 import connect
db = connect(':memory:')
db.execute('CREATE TABLE readings(id INTEGER PRIMARY KEY, label TEXT, data BLOB)')
db.execute('INSERT INTO readings VALUES (?, ?, ?)', (2, 'café', b'\x00'))
db.execute('INSERT INTO readings VALUES (?, ?, ?)', (1, None, b'a'))
db.commit()
print(db.execute('SELECT id, label, data FROM readings ORDER BY id').fetchall())
print(db.execute('SELECT ?, ?, NULL', (True, 2.5)).fetchone())
db.close()
"#;
    let expected = fixture.output(false, false, &["-c", pure_sql]);
    assert!(expected.status.success(), "{expected:?}");
    assert_same(
        "SQLite private report",
        &expected,
        &fixture.output(true, true, &["-c", pure_sql]),
    );

    let version = ["-c", "import sqlite3; print(sqlite3.sqlite_version)"];
    assert_delegates(
        "SQLite library version",
        fixture.output(true, true, &version),
    );
    assert_same(
        "SQLite library version",
        &fixture.output(false, false, &version),
        &fixture.output(true, false, &version),
    );

    let path = fixture.0.join("attached.sqlite");
    let code = r#"import sqlite3, sys
db = sqlite3.connect(':memory:')
db.execute('ATTACH DATABASE ? AS attached', (sys.argv[1],))
db.execute('CREATE TABLE attached.records(id INTEGER)')
db.close()
"#;
    let args = ["-c", code, path.to_str().unwrap()];
    assert_delegates("SQLite ATTACH", fixture.output(true, true, &args));
    assert!(
        !path.exists(),
        "native execution created an attached database"
    );
    assert!(fixture.output(true, false, &args).status.success());
    assert!(path.is_file());

    fs::write(
        fixture.0.join("datetime.py"),
        "raise RuntimeError('local datetime import')\n",
    )
    .unwrap();
    let args = ["-c", pure_sql];
    let actual = fixture.output(true, false, &args);
    let expected = fixture.output(false, false, &args);
    assert_delegates(
        "SQLite transitive import shadowing",
        fixture.output(true, true, &args),
    );
    assert_same("SQLite transitive import shadowing", &expected, &actual);
}

#[test]
fn matplotlib_headless_output_matches_cpython() {
    let fixture = Fixture::new();
    if !fixture.has_package("matplotlib") {
        eprintln!("optional CPython package matplotlib unavailable");
        return;
    }
    let code = r#"import matplotlib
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
"#;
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
    assert_delegates("matplotlib Agg", run(true, true, &through_path));
    assert!(!through_path.exists());
    assert_same(
        "matplotlib Agg",
        &expected,
        &run(true, false, &through_path),
    );
    let png = fs::read(direct_path).unwrap();
    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
    assert_eq!(
        &png[16..24],
        [240u32.to_be_bytes(), 160u32.to_be_bytes()].concat()
    );
    assert_eq!(png, fs::read(through_path).unwrap());
}

#[test]
fn classes_decorators_and_dataclasses_run_natively() {
    let fixture = Fixture::new();
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/classes");
    let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    assert!(!names.is_empty());
    for path in names {
        let args = [path.to_str().unwrap()];
        let expected = fixture.output(false, false, &args);
        assert!(expected.status.success(), "{path:?}: {expected:?}");
        // No CPython on PATH: any fallback would fail with PRY001.
        assert_same(&path.display().to_string(), &expected, &fixture.output(true, true, &args));
    }
}

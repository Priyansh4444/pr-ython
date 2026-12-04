# pr-ython

**A drop-in `python` / `python3` that starts in ~1.4 ms instead of ~17 ms.**

## Why this exists

Coding agents call Python constantly, usually for tiny throwaway jobs: parse
some JSON, walk a directory, grep with `re`, run a subprocess, print a
summary. An audit of the tool calls on this machine (`audit.py`, results in
`tool-calls.csv` and `python-features.csv`) found that most of those
invocations use a small, predictable slice of the language and standard
library. Yet every one pays CPython's ~17–30 ms startup and import cost,
thousands of times a day.

pr-ython is a single static Rust binary that you put in front of `python` and
`python3`. When a script fits the supported subset, pr-ython runs it
natively: it parses, resolves and interprets in one process in about a
millisecond, with no build step, cache or generated files. When it doesn't,
pr-ython hands the exact same command, arguments and stdin to the real CPython
before printing anything. Neither you nor the agent changes anything.

The goal is Bun-style speed for agent scripts with full compatibility: native
paths for the common cases and CPython for everything else. See
[ROADMAP.md](ROADMAP.md).

| Startup (median of 100, harness run natively by pr-ython) | time |
|---|---|
| `pr-ython -c 'print(1)'` | 1.43 ms |
| `bun -e 'console.log(1)'` (Bun 1.4.4) | 5.31 ms |
| `python3 -c 'print(1)'` (CPython 3.15) | 16.98 ms |
| `pr-ython -c 'import json; print(json.dumps(...))'` | 1.64 ms |
| `bun -e 'console.log(JSON.stringify(...))'` | 5.99 ms |
| `python3 -c 'import json; print(json.dumps(...))'` | 28.23 ms |

Reproduce: `pr-ython --native benchmarks/startup/startup.py ~/.bun/bin/bun`.

### How it stays correct

- **Fallback before output.** stdout and stderr are buffered until the first
  external side effect. An unsupported construct or an uncaught exception
  before that point discards the buffer and re-runs the program in CPython,
  which prints the exact output and traceback.
- **Static checks first.** Unsupported imports, unknown attribute names,
  locally shadowed stdlib modules (a `json.py` next to the script),
  virtualenvs and `PYTHON*` settings all select CPython before anything runs.
- **Exact or unsupported.** Float repr, `str.format`, JSON errors, OSError
  messages, set ordering and sort stability either match CPython 3.15 byte
  for byte or are treated as unsupported.
- **Differential tests** compare thousands of generated expressions and the
  library workloads against `python3`.

### What runs natively

The language core (functions, closures, comprehensions, generators,
exceptions, `with`, f-strings), plus `json`, `re`, `pathlib`, `os`,
`os.path`, `sys`, `subprocess` (`run`, `check_output`, `call`, `check_call`,
`getoutput`), `shutil`, `glob`, `fnmatch`, `time`, `math`, `statistics`,
`collections`, `itertools`, `functools`, `operator`, `textwrap`, `string`,
`copy`, `base64`, `hashlib`, `types`, `typing`, and simple `sqlite3` reports.
Classes, decorators, `async`, NumPy and pandas, among others, run in CPython.

## Install and enable

The build uses a C compiler for the bundled SQLite engine.

```sh
cargo install --locked --path .
source ./shell/pr-ython.bash
```

The Bash file defines both `python` and `python3`. With it loaded, eligible
`-c` and `.py` invocations pass through pr-ython. Options such as `--version`
and `-m`, interactive use, and piped source keep their normal interpreter.
For a noninteractive shell, enable alias expansion and source the file on a
separate line before using either alias. For programs that spawn Python
directly, put a directory containing a symlink to pr-ython named `python`
or `python3` ahead of the corresponding CPython executable on PATH.
Fallback from a shell alias or symlink uses the same executable name.
Calling `pr-ython` directly searches for `python` and then `python3`.
Run `unalias python python3` to remove both Bash aliases for the session.

```sh
python3 -c 'import json; print(json.dumps({"ok": True}))'
python3 report.py input.json
```

## Native Python

Native execution includes common integer and string operations, collection
operations, loops, functions, comprehensions, and parts of the standard
library, including `json` and `pathlib`. Module and language coverage is
partial. For example, this script can run without CPython:

```python
import json
import sys
from pathlib import Path

data = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))
print(len(data["rows"]))
print(json.dumps(data["rows"][0]))
print(sum(row["ms"] for row in data["rows"]))
```

For recognized read-only reports in automatic mode, pr-ython validates the
whole JSON document but builds only the values the script selects. This covers
literal dictionary keys, nonnegative array indexes, array lengths, and prints
of those results, including supported `json.dumps` formatting. It can also
combine `sum`, `min`, and `max` over integer arrays or a literal field of each
record in one scan. General uses of a parsed document continue through the
interpreter.

Use `pr-ython --native report.py input.json` to require standalone execution,
or `pr-ython --check report.py` to check syntax, names, and imports without
running the script. Passing the static check does not guarantee that all
runtime operations will be supported. Strict mode also accepts `-c CODE` and
`-` for piped source.

Automatic mode checks local import shadowing, then runs supported side
effects natively: file writes, `subprocess` launches and stdin reads. After
the first side effect, CPython can no longer re-run the program. If a later
operation is unsupported, pr-ython stops with an error that names it. Set
`PR_YTHON_EFFECTS=cpython` to delegate any script that would cause a side
effect. Explicit `--native` never delegates and reports native errors.
Native runs bypass CPython startup hooks. Virtual environments and
`PYTHON*` environment settings select CPython in automatic mode. Native
source is bounded to 8 MiB. Automatic native file reads use regular files
up to 64 MiB. Matplotlib, NumPy, pandas, Pillow, and ReportLab use the
selected CPython and its installed packages.

### SQLite reports

Native execution can run simple `sqlite3` reports on a private `:memory:`
connection or a database the script explicitly opens as immutable. It
supports ordinary tables in private memory, bound scalar parameters,
selected rows with deterministic ordering, `count(*)`, `fetchone()`, and
`fetchall()`. For example, an in-memory query can run without CPython.

```python
import sqlite3

db = sqlite3.connect(':memory:')
print(db.execute('SELECT ?, ?', ('north', 21)).fetchone())
db.close()
```

For file-backed snapshots, the URI must include `immutable=1` and the
database must be a regular rollback-journal file within the native read
limit. Set `immutable=1` only for a database that cannot change while the
report runs. Ordinary connections, WAL databases, unsupported queries, and
queries that fail delegate to CPython. [SQLite URI parameters](https://www.sqlite.org/uri.html#recognized_query_parameters)

## Recover the CPython executable

```sh
python3 --cpython-path
PR_YTHON_EXPLAIN=1 python3 report.py input.json
PR_YTHON_DISABLE=1 python3 report.py input.json
```

The path query prints an absolute PATH candidate and skips the launcher
and byte-identical copies. Set `PR_YTHON_CPYTHON` to an absolute interpreter
path to bind fallback explicitly. That also disables the automatic native
path. Direct CPython is preferable when startup hooks or precise process
semantics matter. The Rust launcher can normalize closed standard file
descriptors and pass an absolute path as the interpreter's process name.

## Native file plans

```sh
pr-ython --files --help
pr-ython --files size input.bin count input.bin '#'
pr-ython --files histogram input.bin
pr-ython --files replace input.txt TOKEN replacement > output.txt
```

File plans accept `cat`, `size`, `count`, `histogram`, and `replace`. They
run in order in one process and open inputs read-only. Histogram prints
256 comma-separated byte counts. Replacement emits nonoverlapping matches
to stdout and reads the input into memory. Use a distinct output file
when redirecting stdout.

## Measurements

Run `cargo test --locked` for CLI parity, fallback, and the generated
differential matrix against `python3`. Optional package checks run when
their Python packages are installed. The static benchmark build on Linux
uses the following commands.

```sh
CARGO_TARGET_DIR=target/static RUSTFLAGS='-C target-feature=+crt-static' \
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked
python3 benchmarks/json_scripts.py
```

- [Performance and corpus report](PERFORMANCE.md)
- [Local tool records](tool-calls.csv) and [Python features](python-features.csv)
- [Public Terminal-Bench tool records](public-tool-calls.csv) and [Python features](public-python-features.csv)

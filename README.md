<p align="center"><img src="assets/pry-thon.svg" width="220" alt="pry-thon: a deadpan python with messy hair, drawn in white ink on black"></p>

# pr-ython

**A drop-in `python` / `python3` launcher with a native Rust interpreter and CPython fallback.**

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
  external side effect. An unsupported construct before that point discards
  the buffer and re-runs the program in CPython. So does an uncaught
  exception whose traceback pr-ython could not reproduce exactly; for
  programs on stdin it usually can, down to the frames of `pathlib`,
  `subprocess` and `json`, which it reads from the installed library.
- **Static checks first.** Unsupported imports, unknown attribute names,
  locally shadowed stdlib modules (a `json.py` next to the script),
  virtualenvs and `PYTHON*` settings all select CPython before anything runs.
- **Exact or unsupported.** Float repr, `str.format`, JSON errors, OSError
  messages, set ordering and sort stability either match CPython 3.15 byte
  for byte or are treated as unsupported.
- **Differential tests** compare thousands of generated expressions and the
  library workloads against `python3`.

### What runs natively

For small `python -c` and `python3 -c` commands, static Linux x86-64
release builds can run integer arithmetic, assignments and simple prints
before the full runtime initializes. A fresh process printed a string in
[103 µs median on the test machine](PERFORMANCE.md#scalar-command-startup).
Files, imports and more complex expressions use the regular launcher.

The language core (functions, closures, comprehensions, generator functions
and expressions, exceptions, `with`, `match`, f-strings), classes (inheritance, `super()`,
properties, static and class methods, operator and container protocols,
context managers, exception subclasses), decorators, `dataclasses`, plus `json`, `re`, `pathlib`, `os`,
`os.path`, `sys`, `subprocess` (`run`, `check_output`, `call`, `check_call`,
`getoutput`, and `Popen` without pipes), the numbers of `signal`, `ast.parse` and `compile` to
check a source, `shutil`, `glob`, `fnmatch`, `time`, `math`, `statistics`,
`collections`, `itertools`, `functools`, `operator`, `textwrap`, `string`,
`copy`, `base64`, `hashlib`, `struct`, `datetime`, `heapq`, `bisect`, `types`,
`typing`, `enum`, `warnings`, `contextlib`, `logging`, `abc`, `collections.abc`, `io` (`StringIO`, `BytesIO`, `TextIOWrapper`), `tomllib`, `html`,
reading with `zipfile` and `gzip`, and the quoting and query strings of
`urllib.parse`. `argparse` and the rest of `textwrap` run from the source in the
installed CPython's library, of which a function is parsed when the program
first calls it. Imports of the project's own Python files run natively as well,
beside the script or in directories it adds to `sys.path`, with packages, their
submodules and relative imports. Directories without an `__init__.py` and
`from module import *` still go to CPython. `async`, `complex`, NumPy and
pandas, among others, run in CPython.

Three libraries run natively too, without starting CPython:

- `sqlite3`, with SQLite built in.
- `urllib.request`: `urlopen` and `Request` over HTTP and HTTPS, with redirects and errors.
  Certificates are checked against those that the system's OpenSSL has.
- Pillow, if CPython has version 13.0.0 installed: `Image.open`, `new`, `merge`, `save` and
  the usual methods of images, for PNG and JPEG files, and `ImageChops`. Pixels and files are
  the same to the last bit.

What they lack, such as proxies, `ImageDraw` or progressive JPEG files to write, goes to CPython.

| Whole run, median of 31 | CPython 3.15 | pr-ython | |
|---|---|---|---|
| open a PNG and print its size | 33 ms | 1.6 ms | 21x |
| request 2,000 records of JSON from a local server | 46 ms | 3.5 ms | 13x |
| `sqlite3`: make a table of 100 rows and sum them | 12 ms | 1.9 ms | 6.5x |
| crop, shrink and save a noisy screenshot as PNG | 88 ms | 34 ms | 2.6x |
| `sqlite3`: group 50,000 rows of a file | 20 ms | 8.8 ms | 2.3x |
| `sqlite3`: insert 100,000 rows and read them | 61 ms | 34 ms | 1.8x |
| shrink a photo of 9 megapixels and save it as JPEG | 66 ms | 44 ms | 1.5x |
| save that photo again | 101 ms | 85 ms | 1.2x |

The [benchmark](benchmarks/interpreter/native_libraries.py) checks that output and files are the
same. The more work a script leaves to SQLite, Pillow or the network, which are fast in CPython
too, the less there is to gain.

Integers stay inline while they fit in 64 signed bits. Supported operations
promote larger results to integers of up to 14,284 bits, then return to
inline storage when possible. Operations beyond that limit can require
CPython. The interpreter also handles NaN identity in containers and restores
CPython's iteration order for numeric sets built by individual insertions
on 64-bit systems.

The [generated file benchmark](PERFORMANCE.md#generated-python-files)
covers 1,000 synthetic scripts. The default differential test requires all
1,000 to match CPython 3.15 in both automatic and strict native mode,
including stdout, stderr and exit status. This includes scripts that raise
exceptions. For supported single-frame file errors, pr-ython parses the
failed line again to highlight the expression without executing it twice.
The same goes for each line of a project's modules that a traceback shows.
Ambiguous tracebacks can still require CPython.

### Machine code for hot loops

Loops and functions that work on `int`, `float` and `bool` compile to
machine code with [Cranelift](https://cranelift.dev) once they are hot: a
`for`/`while` loop after 200 iterations (when it has at least 1,000 left or
keeps recurring), a function after 50 calls with numeric arguments. Compiling
takes as long as interpreting a few thousand runs of a short body, so a body
without loops or calls waits until it has run, or is sure to run, that often.
A loop that has compiled once runs natively from its first iteration the next
time it starts. Types are inferred from the values on entry, so each variable keeps
one machine type for the whole region.

Loops can also work on lists whose elements share one of those types, and on
ASCII strings: `xs[i]`, `xs[i] = v`, `xs[i] += v`, `len(xs)` and `for x in xs`
all run in machine code. A variable can hold a string of at most one character
or `None`, which makes scanners compile: `ch == "x"`, `ch in "([{"`,
`ch.isdigit()`, `ord(ch)` and `quote = None` are operations on an integer. The
same goes for loops over `enumerate`, `zip`, tuples and dicts and their
`items()`, `keys()` and `values()`, which bind their targets without making a
tuple per item, and comprehensions over them. Finding, adding and removing items
of dicts, sets and lists is one call from the compiled loop, and so are reading
and setting attributes of objects; small functions and methods become part of
the loop that calls them. Statements outside that subset, such as `print(...)`,
`cur = [0] * n` or `raise`, stay in the loop and run in the interpreter as
callouts, so one of them does not stop a loop from compiling. When a compiled loop meets an
item of another type or an int past 64 bits, the interpreter goes on from that
statement. Only in a nested loop that has already had effects does the program
hand off to CPython, as any other unsupported case does.

The compiled code follows the interpreter exactly. Integer overflow,
division by zero, `math.sqrt` of a negative number and similar edge cases
leave the fast path through the interpreter's own operators, so errors,
messages and tracebacks match. `PR_YTHON_JIT=0` turns the tier off, and
`PR_YTHON_JIT=eager` compiles hot code without waiting for it to pay off.

| Script | CPython 3.15 | Tree-walker | Native tier |
| --- | ---: | ---: | ---: |
| `t += i` over `range(10**8)` | 3,382 ms | 1,482 ms | 49 ms |
| Trial-division primes below 2M | 1,977 ms | 4,831 ms | 287 ms |
| Recursive `fib(35)` | 450 ms | 1,400 ms | 67 ms |
| Mandelbrot 400×400 | 382 ms | 457 ms | 25 ms |
| 5M-step two-body simulation | 984 ms | 784 ms | 172 ms |
| 2M-iteration loop with dict inserts | 112 ms | 84 ms | 90 ms |
| LCS of two 1,200-character strings (list DP) | 146 ms | 171 ms | 18 ms |
| Sieve of Eratosthenes to 2M, then `sum` | 119 ms | 201 ms | 58 ms |

Times include process start (about 2 ms) and compilation (about 1 ms for
the first region). A `for x in data` loop summing squares of 3M floats takes
13 ms against CPython's 105 ms, measured inside the script. Code that stays
in the tree-walker ranges from somewhat faster than CPython (building lists
with comprehensions) to 2-3x slower (function calls, method calls and
generator expressions over short lists).

## Install and enable

On Linux or macOS (x86_64 or arm64), with Python 3 installed. Any x86-64 processor will do, and any
Linux distribution, Alpine included. Windows needs WSL.

```sh
curl -fsSL https://raw.githubusercontent.com/Priyansh4444/pr-ython/main/install.sh | sh
```

The installer downloads a release binary and checks its sha256, or builds
from source with Rust 1.97+ when no release fits. It puts `python3` (and
`python`, if you already have one) shims in `~/.local/share/pr-ython/shims`,
smoke-tests them, and only then adds that directory to the front of PATH in
your bash, zsh and fish startup files, inside a marked block. Every program
that runs `python3` from PATH, agents included, now goes through pr-ython;
CPython stays installed and handles anything pr-ython does not run.

```sh
sh install.sh --try        # install, but edit no startup file; prints the PATH line to use
sh install.sh --yes        # no prompts
pr-ython-uninstall         # remove the shims and the startup-file blocks
```

From a checkout, `cargo install --locked --path .` builds the binary and
`PR_YTHON_BINARY=~/.cargo/bin/pr-ython sh install.sh` installs that one.

Inline code, scripts and piped source (`python3 - <<EOF`, `cmd | python3`)
all run natively when they fit. Anything else, including `-m`, interactive
use, virtualenvs and `PYTHON*` settings, goes to CPython with the same
arguments and the same stdin.

```sh
python3 -c 'import json; print(json.dumps({"ok": True}))'
python3 report.py input.json
```

## Libraries pr-ython does not run: `--warm`

A script that uses NumPy, matplotlib, or parts of Pillow, `sqlite3` or `urllib.request` that are
not native runs in CPython, and often spends more time importing than working. On Linux, pr-ython
can keep a CPython that has these libraries loaded and run each script in a copy of it:

```sh
pr-ython --warm on       # also: off, status
```

| `python3 -c ...` (median of 31) | CPython 3.15 | warm | |
|---|---|---|---|
| `import numpy`, sum an array | 50 ms | 4.0 ms | 13x |
| `import numpy`, multiply two 200 by 200 matrices | 59 ms | 5.1 ms | 11x |
| `import numpy`, then fail with a traceback | 60 ms | 4.1 ms | 15x |
| draw a chart with matplotlib and save a PNG | 339 ms | 86 ms | 3.9x |

What remains is the script's own work and 3 to 5 ms around it, so a script that CPython
finishes in 15 ms cannot get ten times faster.

It is off unless you turn it on, because it leaves processes running: a waiting interpreter and
the copy it has ready take about 75 MB together. There is one pair for each set of environment
variables, and another for scripts that use matplotlib or ReportLab, up to three pairs in all.
They exit after five minutes without use. The first script runs as usual and starts them.

The copy is made before CPython reaches the program, and goes through the rest of CPython's own
startup with the script's arguments, environment, directory and streams. The libraries are out of
sight until the script imports them. Of 1,319 recorded agent scripts that pr-ython hands to
CPython, 1,286 ran in a warm copy. Two vary between runs of CPython itself and one prints how long
a request took; the other 1,283 gave the same output, errors and exit codes as in a new process.
Their median time, six at once, fell from 82 to 11 ms. pr-ython starts CPython as usual whenever it cannot promise that: at a terminal, in a
virtual environment or a sandbox, under other resource limits, after an imported file has
changed, when a file beside the script shadows an import, and for scripts that mention `gc`,
`weakref`, `__del__` or `sys.modules`.

What a script can still notice: its parent process is the waiting interpreter, it is in a process
group and session of its own, `time` does not count its CPU use, and scripts that share an
interpreter share its hash seed and memory addresses, so sets of strings have the same order in
each. On CPython 3.14 and later, a copy that has nothing left to write or close ends without
taking the interpreter apart. Some builds of CPython also keep one more file open.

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

The Rust decoder parses the full document and builds ordinary Python values.
For arrays of objects, it remembers up to 16 key spellings from the previous
row. An exact match through the colon lets it reuse the decoded key. Every
value is still parsed, and reordered, escaped or duplicate keys follow normal
dictionary rules. See the [file benchmarks](PERFORMANCE.md#agent-file-benchmarks)
for timings on JSON, line scans and numeric reductions.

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
effect. The runtime flushes open buffered writers at shutdown, including
files still reachable from cycles. Use a context manager to catch errors
from closing a file inside your script. Explicit `--native` never delegates
and reports native errors.
Native runs bypass CPython startup hooks. Virtual environments and
`PYTHON*` environment settings select CPython in automatic mode. Native
source is bounded to 8 MiB. Automatic native file reads use regular files
up to 64 MiB. Matplotlib, NumPy, pandas, and ReportLab use the
selected CPython and its installed packages; `--warm` above makes starting
them fast.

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
semantics matter. The Rust launcher can pass an absolute path as the
interpreter's process name.

## Code standards

The crate builds with clippy's pedantic and nursery groups denied, plus
`unwrap_used`, `expect_used`, `indexing_slicing`, `arithmetic_side_effects`,
`as_conversions`, `string_slice` and `panic`, with no `#[allow]` escapes.
Integer overflow, bad indexes and similar conditions become ordinary
fallbacks to CPython instead of panics.

## Release builds

Published binaries are trained on sample programs before the final compile,
which takes a few minutes and makes them about 10% faster than a plain
`cargo build --release`. To build one yourself:

```sh
rustup component add llvm-tools
tools/optimize.sh x86_64-unknown-linux-gnu ./pr-ython
PR_YTHON_BINARY=./pr-ython sh install.sh
```

## Measurements

Run `cargo test --locked` for CLI parity, fallback, and the generated
differential matrix against `python3`. Optional package checks run when
their Python packages are installed. While working on the code, add
`--profile quick`, which rebuilds in seconds instead of minutes. The static benchmark build on Linux
uses the following commands.

```sh
CARGO_TARGET_DIR=target/static RUSTFLAGS='-C target-feature=+crt-static' \
CARGO_PROFILE_RELEASE_STRIP=symbols cargo build --release --locked
python3 benchmarks/json_scripts.py
```

`python3 benchmarks/suite.py PR_YTHON` compares 109 programs of ten areas with CPython, and shows
[where pr-ython gains least](PERFORMANCE.md#a-suite-of-109-programs).

- [Performance and corpus report](PERFORMANCE.md)
- [Local tool records](tool-calls.csv) and [Python features](python-features.csv)
- [Public Terminal-Bench tool records](public-tool-calls.csv) and [Python features](public-python-features.csv)

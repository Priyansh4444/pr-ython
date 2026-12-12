# Roadmap: Bun-level speed, CPython-level coverage

## Where Bun's speed comes from

1. **Fast startup.** It ships one native binary, does no import-time work, and
   loads modules lazily.
2. **Hot APIs in native code.** `Bun.file`, `Bun.spawn`, `Bun.Glob`,
   `bun:sqlite` and its JSON and HTTP stacks are written in Zig or C++ rather
   than in JavaScript.
3. **The best C libraries.** It uses SQLite, mimalloc, libdeflate and zlib-ng,
   BoringSSL, simdutf, c-ares and picohttpparser.
4. **A JIT.** JavaScriptCore makes long-running loops fast.

pr-ython already has the first two for the subset it covers. Startup is
about 1.4 ms, against 5.3 ms for Bun and 17 ms for CPython.

## Can we take Bun's modules and bind them from Rust?

Partly, and the useful part is the C libraries underneath them.

- Bun's own modules are Zig and C++ written against JavaScriptCore's object
  model and event loop. `Bun.Glob`, for example, returns JS values and expects
  to run inside Bun's VM. Exporting them through a C ABI would mean forking
  and maintaining large parts of Bun, and they still would not produce Python
  objects or Python's exact error messages. That is a poor trade.
- The libraries Bun builds on are plain C or C++ and already have Rust
  bindings. Using them directly gives the same speed at much lower cost.

| Bun component | What pr-ython uses or should use |
|---|---|
| `bun:sqlite` (SQLite + statement cache) | `rusqlite` with `prepare_cached`; the narrow report engine was removed, so `sqlite3` falls back for now |
| mimalloc | `mimalloc` crate as the global allocator |
| simdutf / highway | `simdutf8` and `memchr` for UTF-8 checks and line scanning |
| libdeflate / zlib-ng | `libdeflater` / `zlib-rs` for `gzip` and `zlib` |
| BoringSSL, HTTP client | `rustls` + `ureq` for `urllib.request` reports |
| `Bun.spawn` (posix_spawn / vfork) | `posix_spawn` path for `subprocess` |
| `Bun.file` (zero-copy) | `copy_file_range` / `sendfile` for `shutil.copy*`, `mmap` for large reads |
| `Bun.Glob` | already ported: exact CPython 3.15 `glob` and `pathlib` traversal order |

The license is fine: Bun is MIT, and borrowing its ideas and algorithms is
straightforward.

## "Do everything"

Full compatibility comes from the CPython fallback, which already handles
any program correctly. Native coverage grows where agents actually spend
time, measured with `audit.py` and `pr-ython --check` over recorded scripts.

Next steps, in order of measured impact:

1. ~~Classes and decorators~~ (done, including dataclasses and
   `functools.lru_cache`). Generators (`yield`) are next.
2. **`argparse`, `datetime`, `csv`, `collections.deque`/`namedtuple`,
   `dataclasses`.**
3. **Arbitrary-precision integers** instead of falling back on i64 overflow.
4. ~~Native code for numeric loops~~ (done: a Cranelift tier for `int`,
   `float` and `bool` loops and functions, 7-65x faster than CPython on
   those), now including lists of numbers, ASCII strings and `for x in xs`
   loops. Next: comprehensions compiled like loops, a real deoptimization path
   instead of handing off to CPython when a list's element type changes, and a
   register VM with inline caches for code heavy in calls and objects, which the
   tree-walker still runs about 2-3x slower than CPython 3.15.
5. **The allocator.** `simdutf8` and `memchr` now validate and scan text.
   mimalloc made JSON and text workloads 1.6-1.8x faster in a trial but added
   about 1 ms to every start (2.0 to 3.1 ms), so it waits on a lighter
   configuration.
6. **Carets in post-commit tracebacks**, so stderr matches CPython after a
   side effect too.
7. **Warm copies** (`--warm`, done for Linux): a hand-off forks a CPython that
   has made the script's imports. Next: more packages once checked (pandas,
   SciPy), virtual environments, and Pillow's image plugins, which it loads at
   the first save.

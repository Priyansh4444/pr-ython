# How fast can pr-ython get?

The answer depends on what must stay compatible. On an Intel Core Ultra 7
255H running Linux x86-64, a minimal Rust ELF parsed a literal, wrote it and
exited in **140 µs median**. A bare ELF writing the same bytes took **129 µs**
in the same test. With normal Rust runtime behavior and automatic CPython
fallback, the static launcher took **418 µs** in that experiment. These are
warm-page-cache process launches, with startup and reaping included.

The final executable, including interpreter recovery and venv detection,
measured **0.684 ms static**, **0.886 ms dynamic**, and **8.066 ms CPython**
for the same literal in the separate 100-launch harness. The static
launcher was within measurement noise of `/usr/bin/true` at 0.680 ms.
For the stdin JSON fixture, direct CPython took 14.724 ms and static
fallback took 15.531 ms. These are workload-specific process latencies.

## Trained and laid out release builds

`tools/optimize.sh` builds the published binaries as CPython builds its own:
compile, count what runs on the synthetic programs in `tools/training` and
the test fixtures, then compile again with the counts. On x86-64 Linux it then
traces which functions each of those programs enters and links the common ones
next to each other, because most of a launch is page faults. Structures of 72
to 128 bytes are now copied word by word, in builds from source as well. LLVM had chosen `REP MOVS` for
them, which takes about 30 cycles to start, and did so more often when it had
a profile.

The same round added a free-list allocator for small blocks, a single function
for all binary operator levels in the parser, cached argument matching for
calls, and a C `main` that skips the parts of process start-up a script
cannot observe.

Median µs to first output, 400 randomized rounds on CPU 2 of an Intel Core
Ultra 7 255H. Other builds were running, so compare the columns and not the
absolute values. "Before" is the build of December 13.

| Command | Before | Plain build | Trained build |
|---|---:|---:|---:|
| Print a string | 112 | 109 | 114 |
| Parse JSON with `-c` | 485 | 327 | 292 |
| Script with argv | 485 | 320 | 278 |
| 14-line script using json, re, Counter and f-strings | 1,910 | 641 | 598 |

User-mode cost of real scripts, which shared load does not distort:

| Programs | Before | Trained build |
|---|---:|---:|
| 400 sampled agent scripts, M instructions | 452 | 241 |
| 400 sampled agent scripts, M cycles | 381 | 260 |
| Card game simulation with short generators, G cycles | 12.97 | 7.71 |
| Second simulation of that kind, G cycles | 10.03 | 5.78 |

Training costs something: a launch that prints one literal gains nothing, and
hot functions grow because more is inlined into them, which takes back part of
the page faults the layout saves.

### What still loses to CPython

The card game simulation above takes 6.9 G cycles against 6.1 G in CPython
(7.7 G before generator expressions compiled, see the next section). It spends
its time creating generators over two or three items, each calling a small
function, and the interpreter's setup for those outweighs the work. The second
simulation had the same problem and is now slightly ahead, at 5.7 G against
6.0 G. Scripts handed to CPython pay for the hand-off on top of
CPython's own time.

## Leaving a loop anywhere

Compiled code that comes across something it was not made for leaves the rest to the interpreter.
It could do so only at a statement of its outermost loop, so a nested loop was not compiled if
anything in it might fail, such as reading an item of a list whose type nobody can promise. Now it
leaves the address of the statement and the position of every loop around that, and the interpreter
goes on there. [`spec/Standing.tla`](spec/Standing.tla) checks that nothing runs twice or is lost.

Loops compile since that read and set items of lists and dicts which are themselves in variables,
attributes or items, that go over such lists or slices of them, and that create objects of plain
classes. Millions of cycles in user code, with the start of the process, for trained builds on one
performance core:

| Program of the suite | CPython | 0.3.0 | 0.3.1 |
|---|---:|---:|---:|
| `nbody` | 72 | 49 | 28 |
| `plain_class` | 93 | 68 | 41 |
| `graph_search` | 145 | 106 | 65 |

The other programs of the suite take as long as before, apart from noise. Most of them spend their
time outside of such loops, or in the 0.2 ms that starting a process takes.

## Compiled comprehensions

List comprehensions, and generator expressions that `sum`, `min`, `max`, `any`
or `all` consumes at once, compile to native loops once they have seen 10,000
items. Compiling costs about 350 µs, which is why shorter ones stay in the
interpreter. The compiled code has no effects until it finishes: if it meets a
value it was not compiled for, the interpreter runs the comprehension from its
start. Mixed integer and float arithmetic, `/` and exact comparisons of the two
are now inline in compiled code.

`benchmarks/interpreter/comprehensions.py`, best ns per item over 300,000
items. Other work ran on the machine, so small differences mean nothing:

| Comprehension | CPython 3.15.3 | Before | After |
| --- | ---: | ---: | ---: |
| `sum` of squares | 30.0 | 38.0 | 1.2 |
| `sum` of calls to a small function | 43.9 | 75.0 | 1.9 |
| List with a filter | 44.8 | 90.0 | 5.5 |
| List of halves | 42.1 | 60.1 | 4.2 |
| Variance, two passes | 105.6 | 60.0 | 15.2 |
| Neighbouring items by index | 86.4 | 46.1 | 1.7 |
| `max` of an expression | 59.3 | 44.0 | 2.0 |
| `sum(1 for … if …)` | 46.7 | 23.8 | 1.3 |
| Primes with a nested `all` | 111.3 | 56.0 | 7.2 |
| List of strings | 138.1 | 87.8 | 89.3 |
| List of pairs from `zip` | 93.4 | 110.6 | 111.5 |
| Dictionary from `zip` | 67.8 | 206.9 | 166.8 |

The last two did not compile then. They do now, as the next section tells.

Short loop and function bodies without loops or calls of their own now wait
until compiling them can pay off, after 3,000 to 12,000 runs. A loop of 2,000
iterations takes about half the cycles it did. The price is paid by small
functions called 8,000 to 16,000 times, which take 20 to 30% more.

## Loops that unpack

Loops and comprehensions over `enumerate`, `zip`, tuples and dicts compile too,
nested in each other as well. The compiled code reads the items where they are
and binds each target to its part, so no tuple is made. An item of another type,
or a dict that changed its size, ends the compiled code before that item and the
interpreter goes on there. An int that leaves 64 bits ends it at the start of the
statement, with the variables as they were.

User-mode M cycles on an efficiency core for 3,000,000 items, process start
and building the data included:

| Loop | CPython 3.15.3 | Before | After |
| --- | ---: | ---: | ---: |
| `for i, x in enumerate(t)` with item stores | 409 | 796 | 46 |
| `for a, b in zip(xs, ys)`, summing products | 633 | 717 | 32 |
| `for a, b in points`, a list of pairs | 581 | 723 | 38 |
| `for x in t`, a tuple | 232 | 522 | 16 |
| `for k, v in d.items()`, int keys | 544 | 791 | 80 |
| `for k, v in d.items()`, string keys | 646 | 712 | 225 |
| `[(x, y) for x, y in zip(xs, ys)]` | 559 | 692 | 176 |
| `{x: i for i, x in enumerate(xs)}` | 491 | 800 | 307 |
| `for i in range(n)`, summing, 30,000,000 items | 5,195 | 63 | 43 |

Loops over the characters of a string and loops that call `len` on their items
still run in the interpreter and take about twice as long as in CPython. A range
loop around a nested loop of three iterations got 9% slower.

## Dicts and sets

One operation on every entry of a dict or set of 60,000, in ms:

| Operation | CPython 3.15.3 | pr-ython | |
| --- | ---: | ---: | ---: |
| `d.pop(key)`, oldest first | 1.70 | 0.92 | 1.8x |
| `d.pop(key)`, string keys | 1.91 | 1.87 | tie |
| `d.pop(key, None)` | 3.27 | 0.84 | 3.9x |
| `del d[key]`, oldest first | 1.30 | 0.93 | 1.4x |
| `del d[key]`, newest first | 1.39 | 0.79 | 1.8x |
| `d.popitem()` | 1.61 | 0.74 | 2.2x |
| `del d[next(iter(d))]` | 622 | 9.18 | 68x |
| adding a key, then removing the oldest of 1,000 | 19.6 | 17.3 | 1.1x |
| `s.discard(i)` | 1.55 | 0.32 | 4.8x |
| `s.remove(i)` | 1.57 | 0.33 | 4.8x |
| `s.pop()` | 0.97 | 0.36 | 2.7x |
| `d[i] = i`, new keys | 1.10 | 0.91 | 1.2x |
| `s.add(i)`, new members | 1.06 | 0.46 | 2.3x |
| `total += d[i]` | 1.51 | 0.44 | 3.4x |
| `total += d.get(i, 0)` | 1.86 | 0.44 | 4.2x |
| `for _, v in d.items(): total += v` | 1.08 | 0.05 | 22x |
| `if i in s` | 1.39 | 0.41 | 3.4x |
| `d.setdefault(i % 1000, []).append(i)` | 2.26 | 0.76 | 3.0x |

Fastest of 35 calls, over seven runs of
[containers.py](benchmarks/interpreter/containers.py) on one efficiency core. The
row for string keys is from a program that does nothing else, because in this one
both interpreters take anywhere from 1.9 to 4.3 ms for it. They wait for memory
there: pr-ython runs about half the instructions in the same time.

These loops are compiled, and reach the table through one call for each operation.
Code that the compiler does not take runs in the interpreter, where single
operations such as `d[key] = value`, `object.attribute` and `a, b = pair` take up to
a half more cycles than in CPython.

A removed entry leaves a hole, and the table closes its holes once they outnumber
the entries, as in CPython.

## Memory of large structures

Peak resident memory of a program that builds one structure, in MB:

| Structure | CPython 3.15.3 | pr-ython |
| --- | ---: | ---: |
| 1,000,000 integers in a list | 49.0 | 19.4 |
| 1,000,000 floats in a list | 49.0 | 21.4 |
| 500,000 strings in a list | 45.1 | 27.3 |
| 500,000 pairs in a list | 75.6 | 36.7 |
| dict of 500,000 integers | 62.1 | 29.1 |
| dict of 300,000 strings to integers | 45.4 | 26.4 |
| 150,000 dicts of three entries | 48.6 | 40.9 |
| set of 500,000 integers | 44.2 | 32.8 |
| 300,000 objects with two attributes | 58.8 | 41.1 |
| 1,000 lists of 1,000 zeros | 18.2 | 19.3 |

Values take 16 bytes and hold numbers themselves, where a CPython list has 8 bytes
for each item and shares or allocates what they point to. So a list that repeats a
few objects takes twice as much here, and the last row is the one that loses. Run
[memory.py](benchmarks/interpreter/memory.py) to repeat this.

## Standard streams

Output now follows CPython's own buffering: 8 KB of text over a buffer of
128 KB or the file's block size, with standard error flushed by line. Output
of both streams into one file interleaves as it does under CPython. A full
disk or a closed stream produces CPython's message and exit status; before,
output could be lost with status 0. One difference remains: when the reader
of a pipe quits early, as in `| head`, the status matches but the traceback
CPython prints to standard error can be missing.

CPython 3.15.3 rounds a float `sum()` that contains booleans differently from
3.15.2. Where the two rules disagree, pr-ython hands the script to the
installed CPython.

## Fixed address and text-sized regexes

Every script starts through the full runtime except the bounded commands of
the next section. On x86-64 Linux that start no longer relocates anything:
the executable has a fixed address, as the CPython builds it stands in for
do, and skips GCC's registration of unwind tables. `\w`, `\d` and `\s` now
compile to ASCII sets unless the text searched holds other characters, and
`re.match` no longer compiles a second, unanchored matcher.

Median µs to first output on an Intel Core Ultra 7 255H, CPU 2, warm cache,
400 to 500 randomized rounds:

| Command | Before | After |
|---|---:|---:|
| Parse JSON with `-c` | 304 | 247 |
| Script with argv | 305 | 246 |
| 14-line script using json, re, Counter and f-strings | 1,318 | 517 |
| Print a string (scalar path, unchanged) | 79 | 80 |

`LD_LIBRARY_PATH` no longer turns the scalar path off. The static executable
never reads it, and scripts and CPython hand-offs still see it.

## Scalar command startup

On Linux x86-64, a static glibc release can evaluate a bounded `-c`
program before the full runtime relocates. This is a fresh process with
no resident service, saved output or compilation at invocation time.
The [startup benchmark](benchmarks/startup/latency.py) compared the
previous installation at `2f5ac4a` to the new executable on CPU 2 with a
warm file cache. It timed the first stdout read starting before
`posix_spawn`. Each row had 801 trials per build, in randomized order.

| Command | Previous median µs | Updated median µs | Updated p95 µs |
|---|---:|---:|---:|
| Print a string | 381.4 | 103.3 | 148.2 |
| Integer assignment and multiplication | 387.2 | 102.9 | 154.8 |
| Script with argv | 412.2 | 478.0 | 639.0 |
| Parse JSON | 415.9 | 470.7 | 660.2 |

The [mixed run](benchmarks/startup/scalar-launch-us.csv) put simple
output below 300 µs, with a median of 109.3 µs through exit. CPython
3.15.3 took 5,799.8 µs to first output and a write-only assembly program
took 75.2 µs. Median minor faults for the print command fell from 138 to
12. The file and JSON workloads slowed by 16% and 13% in that mix.
In a [separate run](benchmarks/startup/full-launch-us.csv) restricted
to file and JSON commands, both changed by less than 1% over 601 pairs.
The difference between the two mixes remains unexplained.

Across [501 varied commands](benchmarks/startup/varied-us.csv), first
output fell from 407.2 to 114.4 µs for `python` and from 405.0 to
116.6 µs for `python3`. Each output was checked against CPython.
After installation, 401 direct launches per alias with the original
environment took 95.5 and 96.2 µs median for `-c "print('ok')"`.
Their 95th percentiles were 149.3 and 166.6 µs.

The evaluator uses the guarded specialization idea from
[TraceMonkey](https://web.stanford.edu/class/cs343/resources/tracemonkey.pdf)
and [PEP 659](https://peps.python.org/pep-0659/). Here the checks apply
to the whole command. A small Rust enum separates signed integers, borrowed
ASCII strings and constants. The evaluator handles up to eight bindings,
4,096 input bytes and 2,048 output bytes. It checks arithmetic, syntax,
environment variables, launcher identity and virtual environment paths
before writing. On a miss the original stack reaches glibc's normal entry
point, with no output to replay. The build checks the isolated object with
`nm` and `readelf` and uses the regular entry point if those checks fail.
Dynamic, cross-compiled and other platform builds keep the regular entry.

To reproduce, supply absolute paths to both release binaries. The second
benchmark varies arithmetic, variable names and output across 501 commands,
using both aliases with the caller's environment. Python configuration
variables or a virtual environment can disable the early path.

```sh
py="$(pr-ython --cpython-path)"
TMPDIR="$HOME/.cache" "$py" benchmarks/startup/latency.py "$before" "$after" --rounds 801 > launch.csv
TMPDIR="$HOME/.cache" "$py" benchmarks/startup/scalars.py "$before" "$after" > varied.csv
"$py" benchmarks/startup/summary.py < launch.csv
"$py" benchmarks/startup/summary.py < varied.csv
```

## Standard library calls, string lengths and integer sums

The [script benchmark](benchmarks/startup/workloads.py) compares `55802d0`
with `8c8c2f2` on Linux x86-64, CPU 2, with CPython 3.15.3. Each value is
the median of 31 fresh processes in randomized order. Times are in **µs**
from spawning the interpreter through exit and collection. Each script
passed an output check in automatic mode and with CPython off PATH.
The [full results](benchmarks/startup/scripts-us.csv) include controls
for allocation, hashing, imports and a filtered sum.

| Workload | Previous | Updated | CPython |
|---|---:|---:|---:|
| Sum 100,000 squares | 4,069.0 | 844.3 | 14,714.0 |
| Sum 1,000,000 squares | 52,728.5 | 1,153.3 | 87,394.4 |
| Sum 600,000 products with negative step | 54,487.5 | 1,207.3 | 71,811.3 |
| Sum 100,000 squares with a filter | 11,091.1 | 11,193.4 | 26,384.5 |
| 120,000 trimmed lowercase lengths | 13,066.7 | 8,654.3 | 19,867.2 |
| 30,000 integer square roots | 6,109.4 | 4,773.2 | 18,634.9 |
| 30,000 path names | 13,407.1 | 10,512.2 | 23,861.5 |
| 12,000 JSON records | 4,349.0 | 3,963.4 | 25,300.8 |

For a private range iterator, write its element as `start + step*k`.
If the generator yields an integer polynomial `a + b*k + c*k²`, its
sum over `0 <= k < n` is
`n * (6*a + (n-1) * (3*b + c*(2*n-1))) / 6`.
That follows from the sums of the first `n` indices and their squares.
The interpreter walks the expression once. With a fixed expression and
checked 128-bit arithmetic, work is independent of range length. Overflow,
filters, calls and shared iterators leave the usual iteration path intact.

The standard library now resolves functions with compiler-generated matches.
The built-in `len` can measure a borrowed trimmed string directly and
skip case conversion when ASCII guarantees the same length. Unicode
expansions such as `"ß".upper()` still run the conversion.

[Launch timing](benchmarks/startup/launch-us.csv) uses a separate 801-pair
run through a `python3` symlink. Printing a string took
909.9 → 927.3 µs to first output. CPython took
13,815.6 µs and a write-only assembly program took
173.3 µs under the same conditions.
A [second run](benchmarks/startup/launch-reversed-us.csv) swapped the two
benchmark slots and measured 976.4 → 974.9 µs for the same command.
Both CSV files label the older binary as `before`. Neither run reached
the 300 µs target. Absolute times vary with system load.

Reproduce with two release binaries and a real CPython executable.

```sh
py="$(pr-ython --cpython-path)"
TMPDIR="$HOME/.cache" "$py" benchmarks/startup/workloads.py "$before" "$after" --rounds 31 > scripts.csv
TMPDIR="$HOME/.cache" "$py" benchmarks/startup/latency.py "$before" "$after" --rounds 801 > launch.csv
"$py" benchmarks/startup/summary.py < scripts.csv
"$py" benchmarks/startup/summary.py < launch.csv
```

## Startup and Unicode regex handling in microseconds

These Linux x86-64 measurements compare the installed build at `acec34c`
with `22e49bd`. Both builds used the same fresh-process harness, CPU 2,
Btrfs and a warm file cache. Each cell shows the previous and updated
median time to the first read from stdout in **µs**.

| Script | [Tests stopped, 801 pairs](benchmarks/startup/isolated-us.csv) | [Variable load, 2,403 pairs](benchmarks/startup/cross-us.csv) |
|---|---:|---:|
| Print a string | 440.1 → 428.0 | 645.9 → 672.8 |
| Arithmetic | 453.7 → 423.7 | 658.2 → 679.7 |
| File with argv | 502.2 → 475.7 | 727.7 → 729.3 |
| Parse JSON | 507.7 → 488.4 | 718.6 → 741.3 |

Under variable load, three sets of 801 trials alternated which binary
occupied each benchmark slot. Some trials overlapped other tests. After
the tests stopped, a separate run used fresh copies of the same binaries.
That run measured 449.6 µs through exit for the updated print command.
CPython 3.15.3 delivered its first output in 6,352.3 µs and the assembly
control took 78.8 µs. The speedup varied with conditions and the print
command missed the 300 µs target in both comparisons.

Disabling unused regex tables and generating Python word ranges during
the build removed 1,026 relocations and 245,784 bytes from this binary.
The print command incurred 138 median minor faults, down from 145.
For text where the regex engine and Python disagree about word characters,
the runtime compiles a more expensive matcher. A 300-line sample containing
superscripts and combining marks took 5,056 µs versus 3,584 µs previously.
The earlier output was wrong. Case-insensitive word matching involving
U+0345 and excessively expanded patterns can hand off to CPython.
The Unicode data comes from the locked regex-syntax version and may differ
from other Python versions.

To report any run from the harness below in microseconds, use
`"$(pr-ython --cpython-path)" benchmarks/startup/summary.py < latency.csv`.
The summary includes median first output, p95 first output and median
time through exit.

## Fresh launches to first output

On Linux x86-64, the [installed shims](benchmarks/startup/installed.csv) took
**298,615 ns for python** and **303,075 ns for python3** to deliver the
first bytes of `-c "print('ok')"` with the usual PATH. Median times through
exit and reaping were 307,821 and 311,450 ns over 401 launches each.

For a controlled comparison, the [launcher benchmark](benchmarks/startup/latency.py)
runs each build behind its own `python3` symlink, with CPython next on PATH
and 20 unused tool directories at the end. The [meter](benchmarks/startup/first-output.c)
starts immediately before `posix_spawn`, timestamps the first successful pipe
read, then waits for the child. This includes scheduling, execution and output
delivery. It excludes shell startup. Each case passed an output check against
CPython and a separate native-only check before timing.

The [Btrfs run](benchmarks/startup/home.csv) used the installation filesystem,
a warm file cache, CPU 2 and 801 shuffled rounds after ten warmups.
All times below are in nanoseconds. The previous binary was built from
`e8ae494` and the updated binary from `c7fb682`.

| Workload | Previous median | Updated median | Change | Updated p95 | Updated median through exit |
|---|---:|---:|---:|---:|---:|
| Print a string | 331,180 | 308,164 | −6.9% | 466,248 | 319,621 |
| Arithmetic | 335,187 | 306,709 | −8.5% | 470,961 | 316,138 |
| File with argv | 360,410 | 343,113 | −4.8% | 499,517 | 352,996 |
| Parse JSON | 357,512 | 338,475 | −5.3% | 506,897 | 347,795 |

For the same string, CPython 3.15.3 took 5,520,802 ns to first output.
A [write-only assembly program](benchmarks/kernel/write.S) took 73,065 ns.
That control measures the cost of launching and communicating with a minimal
process under these conditions. It gives no universal lower bound. Reaching
1,000 ns would require a different execution model on this host.

Linux now checks environment names without copying every value. The launcher
stops searching an ordinary absolute PATH once it finds the interpreter, and
the resolver skips JIT setup for scripts without functions or explicit loops.
The string benchmark dropped from 125 to 119 median minor faults.
In a separate [tmpfs run](benchmarks/startup/latency.csv), first-output
medians fell by 3.9–6.7%. Arithmetic and JSON p95 rose by 1.7% and 1.1%.
The [SQLite fallback](benchmarks/startup/sqlite.csv) was effectively unchanged
over 151 rounds at 10.261 ms before and 10.215 ms after, versus 9.746 ms
for direct CPython. This measures the entire command.

To reproduce the controlled run, place both binaries and the temporary
directory on the filesystem under test and select an available CPU.

```sh
TMPDIR="$HOME/.cache" "$(pr-ython --cpython-path)" benchmarks/startup/latency.py \
  /path/to/previous /path/to/updated --rounds 801 --cpu 2 > latency.csv
```

## Text processing and counters

This run compares `e8c900c` with `e8ae494` on Linux x86-64, CPU 2, with
CPython 3.15.3. The [raw results](benchmarks/interpreter/text_files.csv)
cover the original 17 agent workloads and 14 additional text workloads.
Each number below is a median in milliseconds over 15 fresh processes in
shuffled order. The file cache was warm. Compare builds within each run.

| Workload | Previous | Updated | CPython | Change |
|---|---:|---:|---:|---:|
| Group 100,000 log lines | 12.153 | 7.783 | 29.184 | −36.0% |
| Extract and lowercase tokens | 14.950 | 10.841 | 28.247 | −27.5% |
| Stop after the first line | 3.824 | 1.596 | 13.705 | −58.3% |
| Strip and uppercase Unicode text | 10.458 | 7.846 | 23.266 | −25.0% |
| Update weighted counters | 9.099 | 6.521 | 24.822 | −28.3% |
| Count 80,000 distinct keys | 8.881 | 9.002 | 19.791 | +1.4% |

Both target workloads, grouping and token extraction, finished faster in
all 15 paired runs. Direct loops over `str.splitlines()` now produce lines
on demand. Ordinary calls still produce lists. String comprehensions can
borrow intermediate substrings when their filters and transforms cannot
invoke user code. Integer counters borrow string keys and use checked
arithmetic. A previous-slot shortcut slowed shuffled keys, so the final
build uses the dictionary's normal lookup.

Across all 31 workloads, 26 medians fell. The largest increase was 4.1%
on a tuple of floats. In a separate 21-run process measurement, median peak
RSS for grouping fell from 17,716 to 9,000 KiB. Token extraction rose from
19,112 to 20,556 KiB. A repeat of the 1,000-file seed 91 corpus matched
CPython natively throughout. Total automatic time changed from 2.245 to
2.239 seconds, which is within run-to-run variation.

Reproduce the two parts of the timing table with separate release binaries.

```sh
taskset -c 2 "$(pr-ython --cpython-path)" benchmarks/interpreter/agent_files.py \
    /path/to/previous /path/to/updated --rounds 15 > agent.csv
taskset -c 2 "$(pr-ython --cpython-path)" benchmarks/interpreter/text_files.py \
    /path/to/previous /path/to/updated --rounds 15 > text.csv
```

## Agent file benchmarks

These [measurements](benchmarks/interpreter/agent_files.csv) compare the
previously installed build and `e8c900c` on Linux x86-64 with CPython 3.15.3.
Each cell is the median wall time in milliseconds over 15 fresh processes
on CPU 2 with a warm file cache. The harness shuffles engine order and
includes startup, script execution, output capture and shutdown. The change
column compares the two pr-ython medians. Negative means faster.

| Synthetic script | Previous | Updated | CPython | Change |
|---|---:|---:|---:|---:|
| Generated file 110 | 90.237 | 10.177 | 29.446 | -88.7% |
| Generated file 710 | 14.625 | 4.433 | 14.184 | -69.7% |
| Print a literal | 1.166 | 1.011 | 9.910 | -13.3% |
| Integer sum | 6.782 | 6.857 | 39.257 | +1.1% |
| Mixed numeric sum | 102.881 | 7.318 | 29.517 | -92.9% |
| Tuple of floats | 75.509 | 6.935 | 25.033 | -90.8% |
| Min and max | 79.449 | 4.557 | 31.467 | -94.3% |
| Filtered series | 12.675 | 13.361 | 23.384 | +5.4% |
| Keep log lines and count | 15.557 | 10.924 | 30.057 | -29.8% |
| Count prefixes via splitlines | 17.681 | 5.366 | 29.297 | -69.7% |
| Count matches in an open file | 12.317 | 8.737 | 18.430 | -29.1% |
| Group by log level | 23.483 | 17.226 | 43.386 | -26.6% |
| Sum fields in a JSON array | 22.736 | 15.656 | 39.105 | -31.1% |
| Read JSON Lines | 23.508 | 20.693 | 54.790 | -12.0% |
| Generate a JSON report | 31.604 | 21.967 | 49.020 | -30.5% |
| Extract log tokens | 38.336 | 33.654 | 56.833 | -12.2% |
| SQLite via CPython | 15.475 | 15.724 | 14.894 | +1.6% |

The [harness](benchmarks/interpreter/agent_files.py) runs ordinary Python
files in automatic mode, checks stdout and stderr on every run and requires
success. It separately verifies native execution with Python removed from
PATH. SQLite used the selected CPython interpreter at the time. All other cases in
this suite ran natively. The scripts include 100,000 log lines, 30,000 JSON
records and two previously slow files from the generated corpus. These are
targeted workloads. Machine load varied during the experiment, so compare
within a row and treat small changes cautiously.

A [separate 1,000-file run](benchmarks/interpreter/agent_holdout.csv) used
seed 91 and one timing per engine per file. Both builds ran all 1,000 files
natively and matched CPython's output, errors and status. Total automatic
wall time was 5.616 s previously, 5.302 s after these changes and 24.484 s
for CPython. That is a 5.6% reduction across this broader mix. The large
speedups on individual reductions apply to a smaller set of programs.

Numeric reductions borrow list or tuple entries and preserve the order of
floating-point operations. Simple filtered counts over text files or private
`splitlines()` generators scan borrowed lines. Automatic `Path` reads avoid a
second full copy for stable regular files with valid UTF-8 and no newline
conversion. Linux x86-64 and AArch64 use a guarded interpreter stack on the
main thread for ordinary scripts. Only x86-64 was measured here.

JSON performance varies with key order and record width. A separate check
of 14 layouts compared just the array key reuse change. Reordered and nested
rows improved, while seven-field rows took about 7% longer over seven rounds.
The decoder still parses all values.

Reproduce using an archived previous executable and a new release build.

```sh
cargo build --release --locked
taskset -c 2 "$(pr-ython --cpython-path)" benchmarks/interpreter/agent_files.py \
    /path/to/previous target/release/pr-ython --rounds 15 > agent_files.csv
taskset -c 2 "$(pr-ython --cpython-path)" benchmarks/interpreter/coverage.py \
    /path/to/previous target/release/pr-ython --seed 91 > agent_holdout.csv
```

## Generated Python files

The previous installed release ran 699 of the first 1,000 files from
[the generator](tools/fuzz.py) natively. The updated release runs all 1,000.
Of these, 896 exit successfully and 104 reproduce CPython's error output
and failure status. Seed 91 also matched on 1,000 of 1,000 files. Both sets
passed with and without the JIT, using `--native` with no Python on PATH.

[The benchmark](benchmarks/interpreter/coverage.py) starts a fresh process per
file, shuffles file and engine order, captures output and compares stdout,
stderr and exit status. It times the two releases in automatic `python3` mode,
including any handoff, and checks native coverage separately outside the timer.
The [raw measurements](benchmarks/interpreter/coverage.csv) cover one pass
on Linux x86-64, Core Ultra 7 255H, CPU 2, CPython 3.15.3, seed 0.

| Total wall time, seconds | Previous | Updated | CPython |
|---|---:|---:|---:|
| 301 formerly delegated files | 11.270 | 2.066 | 9.852 |
| 699 previously native files | 3.964 | 3.583 | 12.716 |
| All 1,000 files | 15.234 | 5.649 | 22.567 |

The updated build took 63% less time overall than the previous one and
82% less on the 301 newly native files. For those 301 the median fell from
26.41 to 4.26 ms. In the previously native group, total time fell but the
median rose from 3.37 to 3.47 ms. Files 110 and 710 were still slower than
CPython. Each file has one timing per engine, so small differences can be
noise. Compare engines within the same run. CPU speed and system load
varied substantially between development runs.

In the first build with full native coverage, profiling file 375 with
`perf record` attributed about 53% of user cycles to statement dispatch,
block execution and cloning values. Simple arithmetic updates and list
writes can now borrow their operands. Guards check for overflow, bad
indexes and custom types before changing state. In seven shuffled runs,
the median for file 375 fell from 869 to 264 ms between the two native
builds. This separate experiment used the intermediate release at
`16ce0aa` and the updated release at `5dc42cd`.

Reproduce with the previous installed binary and the updated release.
Use the real CPython executable to run the harness.

```sh
taskset -c 2 "$(pr-ython --cpython-path)" benchmarks/interpreter/coverage.py \
    /path/to/previous /path/to/updated > coverage.csv
```

`cargo test` includes a sample of such programs, and of those that the other
generators in `tools` make. Set `PR_YTHON_FUZZ_SEED` and `PR_YTHON_FUZZ_COUNT` to
explore other programs. The generator exercises a bounded language subset.
Its coverage does not measure arbitrary Python or third-party packages.

## Instance attributes and methods

On an Intel Core Ultra 7 255H running Linux, I compared the previously installed
release with the updated release and CPython 3.15.3. The
[object benchmark](benchmarks/interpreter/objects.py) starts a fresh process
for each script, checks stdout and stderr against CPython, discards the first
round, and shuffles the order within each subsequent round. Both pr-ython
builds use `--native`. Each loop runs 100,000 iterations on CPU 2.

| Median wall time in ms, [41 rounds](benchmarks/interpreter/objects.csv) | Previous | Updated | CPython |
|---|---:|---:|---:|
| Call a method that updates a field | 12.16 | 8.17 | 11.73 |
| Construct a point and read both fields | 26.92 | 17.66 | 17.86 |
| Read inherited fields in a method | 17.97 | 13.78 | 15.67 |
| Update a field on a 48-field instance | 9.47 | 5.74 | 12.82 |

In a separate six-million-call profile, IndexMap lookup and insertion
accounted for 44% of sampled user cycles in the old method loop. Each
attribute expression now remembers where it found the field. It verifies
the name on the next instance and reads the current value. Class layout
changes invalidate cached class positions, including misses in a base
class. Value cloning was the largest remaining sample group at 17%.

Short scripts showed no consistent gain. In the initial 41 rounds, the
print-only median rose from 0.747 to 0.817 ms. In a
[501-round repeat](benchmarks/interpreter/object_controls.csv) it moved
from 0.747 to 0.754 ms, and the JSON and string script went from 1.107
to 1.143 ms. The process measurements include launch and collection.

Run these commands with CPython 3.15 and paths to the two release binaries.

```sh
taskset -c 2 python3 benchmarks/interpreter/objects.py "$before" "$after" --rounds 41
taskset -c 2 python3 benchmarks/interpreter/objects.py "$before" "$after" --rounds 501 --only startup short_json
```

## A suite of 109 programs

[`benchmarks/suite.py`](benchmarks/suite.py) runs small programs of ten areas, from startup to
libraries, checks that each prints what it prints in CPython, and orders them by how little they
gain. "Work" leaves out what starting an empty program takes, so that a quick start hides nothing.
A program that goes to CPython counts too, with the reason. All
[results](benchmarks/suite.csv) are medians of 5 rounds on one core, compared by geometric mean:

| Area | Programs | Native | Whole run | Work |
|---|---:|---:|---:|---:|
| startup | 6 | 4 | 5.4x | 5.4x |
| numbers | 13 | 11 | 4.8x | 3.8x |
| files | 11 | 9 | 3.7x | 2.8x |
| text | 12 | 12 | 3.5x | 3.0x |
| containers | 14 | 14 | 3.0x | 2.5x |
| libraries | 10 | 7 | 2.9x | 2.6x |
| programs | 8 | 8 | 2.8x | 2.1x |
| functions | 13 | 11 | 2.3x | 1.8x |
| data | 14 | 9 | 2.1x | 1.8x |
| objects | 8 | 8 | 1.6x | 1.3x |
| all | 109 | 93 | 3.0x | 2.5x |

The first run of the suite found loops that were interpreted for one unsupported expression in
them. They compile now. In ms, where the column before is from a busier machine on which CPython
took 18 to 38% longer:

| | CPython | before | now |
|---|---:|---:|---:|
| edit distance: `row[j], last = ...` | 22.4 | 49.7 | 3.0 |
| `math.sin` and `math.sqrt` in a comprehension, with no other loop in the program | 32.5 | 53.0 | 5.0 |
| calls with keyword arguments | 19.7 | 17.3 | 1.8 |
| matrix product in nested comprehensions | 24.0 | 33.8 | 5.1 |
| sort 200,000 floats, twice | 92.0 | 89.5 | 30.1 |

The sort orders pairs of 64 bits and a position, where the 64 bits are the number or the first
eight characters, and looks at the values only where those are equal.

Version 0.4.0 runs five more of the programs natively. Those that gained most, in ms, where CPython
took 15% longer at the median in the later run, and up to 44%:

| | CPython then | before | CPython now | 0.4.0 |
|---|---:|---:|---:|---:|
| `pop(0)` and `insert(0, x)` on a long list | 48.8 | 63.0 | 61.2 | 3.0 |
| a sum of fractions | 14.0 | 14.7 (in CPython) | 19.6 | 4.4 |
| generators that feed each other | 22.1 | 34.8 | 28.0 | 18.4 |
| a class with plain attributes and methods | 27.2 | 28.0 | 38.8 | 15.0 |
| n bodies as objects | 26.2 | 25.0 | 29.1 | 11.4 |
| a tree walked with `yield from` | 38.0 | 34.5 | 47.2 | 22.7 |

What is left below CPython's speed, looking at the work alone, are `html.parser` on pages of over
100 kB (0.6x), a parser of small methods (0.8x), objects that are their own iterators (0.8x) and
some of `itertools` (0.9x). No function stands out in their profiles. The time goes to walking the
tree one node at a time and to calls that are not compiled.

## All recorded scripts

`tools/corpus.py` replays the scripts that agents on one machine passed to `python` with `-c` or on
standard input, 14,830 of them, in a sandbox that cannot change anything: once in CPython and once in
pr-ython, comparing output, errors and exit status. Version 0.5.0 runs 14,089 of the 14,655 whose
output does not vary without CPython, where 0.4.0 ran 13,173. Each was then timed three times
as a new process, while other work ran on the machine:

| | Scripts | CPython | pr-ython | Median speedup |
|---|---:|---:|---:|---:|
| run by pr-ython, median | 14,089 | 28.6 ms | 0.8 ms | 35.6x |
| handed to CPython, median | 566 | 45.8 ms | 48.1 ms | 1.0x |
| all together | 14,655 | 935 s | 526 s | 34.9x |

The sum moves less than the median because most of it is waiting: scripts that start other programs,
sleep or use the network take 392 of the 448 seconds of the native ones.

Of the native scripts 13,094 are more than ten times as fast, and 40 were slower. Timed again five
times, 29 of those still were, by up to 66%. They fall in three groups:

- loops over pixels or characters that stay in the interpreter, because their functions return
  tuples or call `min` and `max` on mixed numbers;
- scripts that fail at the very end inside Pillow, which run again in CPython for its traceback;
- scripts that wait for other programs, where the difference is noise.

The changes that brought scripts over were mostly missing pieces of the library rather than speed:
syntax errors with CPython's messages, tracebacks through the standard library, Pillow's drawing,
fonts and filters, `argparse`, `zoneinfo`, `tarfile` and `ast`.

## Native sqlite3, Pillow and urllib.request

Scripts with these libraries went to CPython, where importing them takes longer than most of the
work. They now run without it: SQLite is built in, and the parts of Pillow and `urllib.request`
that recorded scripts use are written in Rust. The [benchmark](benchmarks/interpreter/native_libraries.py)
compares every output and file, and its [results](benchmarks/interpreter/native_libraries.csv)
are in the README.

How far this is from a program that does the same in Rust, in ms (median of 21, one core). The
Rust programs use the `image` and `rusqlite` crates:

| | CPython | pr-ython | Rust |
|---|---:|---:|---:|
| shrink a photo of 4000 by 2250 to 400 pixels, save as JPEG | 52.3 | 30.9 | 70.1 |
| open, convert, crop, shrink and save a PNG | 44.9 | 9.7 | 11.5 |
| group the rows of a SQLite file | 12.3 | 2.0 | 1.3 |
| insert 100,000 rows into SQLite and read them | 75.6 | 43.6 | 24.3 |

The photo is faster than in Rust because the `image` crate decodes all of it, and Pillow, like
pr-ython here, only what a thumbnail needs. The inserts show what Python costs: a generator resumed
and a string made for each row.

libjpeg-turbo's transforms are assembly. Here they are written once over eight numbers of 32 bits,
which are an AVX2 register or, on other CPUs, an array. The compiler had turned the array version
into scalar moves even with AVX2 allowed. The register version took the 211,000 blocks of the photo
from 52 to 23 ms to save and from 35 to 20 to open, and the whole script from 130 to 62 ms against
82 in CPython. All files and pixels are those that Pillow makes.

## Native urllib.parse splitting

`urlsplit`, `urlparse` and `urljoin` used to run from CPython's library source. On the fat-LTO
`--native` release build they were about twice as slow as CPython. They now run in Rust, with the
same result tuples, properties and errors.

Times below are the best of 5 interleaved fresh processes, in ms, including startup. Peak RSS is
the best `ru_maxrss` of those processes, in KiB. CPython is 3.15.3. "Before" is `main` at
`ec1dc8b`.

| Workload | CPython | Before | After |
|---|---:|---:|---:|
| 160,000 `urlsplit` | 824.0 | 1882.0 | 223.2 |
| 160,000 `urlparse` | 827.4 | 1963.3 | 239.3 |
| 52,000 `urljoin` | 319.5 | 768.7 | 82.2 |
| 160,000 `urlsplit` of bytes | 1406.3 | 2742.2 | 221.4 |

| Workload | CPython RSS | Before RSS | After RSS |
|---|---:|---:|---:|
| 160,000 `urlsplit` | 12664 | 12032 | 11592 |
| 160,000 `urlparse` | 12604 | 11784 | 11336 |
| 52,000 `urljoin` | 12552 | 12264 | 11464 |
| 160,000 `urlsplit` of bytes | 12584 | 12092 | 11208 |

Control workloads on the same builds, best of 9:

| Workload | Before | After |
|---|---:|---:|
| 200 `json.loads` of 2,000 records | 105.8 | 111.4 |
| 40,000 `quote` | 287.7 | 294.4 |
| 80 `csv.reader` of 2,000 rows | 198.0 | 195.9 |
| print `1` | 4.0 | 3.9 |

## Items, keys and characters

Subscripts whose object and index are names, constants or simple arithmetic on
integers are looked up by reference, and `d[k] += n` changes the number in place. A
tuple written as a key, as in `grid[r, c + 1]` or `(r, c) in seen`, is hashed and
compared without being built. One-character strings are shared, as in CPython.
User-mode cycles, loop included, on one efficiency core, with plain release builds:

| Operation | CPython | Before | After |
|---|---:|---:|---:|
| `d[k] += 1` | 110 | 263 | 143 |
| `k = w[i & 3]; d[k] = d.get(k, 0) + 1` | 138 | 256 | 176 |
| `s[i & 7]` | 61 | 176 | 106 |
| `(r, i & 15) in s; (r + 1, 99) in s` | 232 | 552 | 363 |
| `g.get((r, i & 15)); g[(r + 1, r - 1)]` | 299 | 616 | 446 |

These still cost more than in CPython.

## Loops over text

A compiled loop can hold a string of at most one ASCII character, or `None`, in a variable,
as its code point. Comparisons become integer comparisons, `ch in "([{"` and `ch.isdigit()` a range
check or a bit test, and `for ch in text` a walk over bytes. Strings that grow (`cur += ch`) stay
with the interpreter, which the loop calls for that statement. User-mode cycles in millions on one
efficiency core over 220,000 characters, process start included, with plain release builds:

| Loop | CPython | Before | After |
|---|---:|---:|---:|
| Match braces with `enumerate`, depth and spans | 54.4 | 32.7 | 4.2 |
| Count brackets outside of quotes, digits | 64.5 | 71.7 | 5.3 |
| `sum(1 for c in text if c in "aeiou")` | 44.1 | 23.1 | 3.1 |
| `"".join(c for c in text if c.isdigit())` | 41.9 | 23.1 | 3.1 |
| `[c for c in text if c.isalpha()]` | 43.4 | 33.5 | 6.6 |
| Tokenizer that collects words and quoted strings | 72.8 | 87.7 | 60.0 |
| Run lengths, appending a tuple per run | 70.2 | 64.9 | 56.3 |
| `d[ch] = d.get(ch, 0) + 1` | 60.2 | 26.4 | 28.3 |

CPython takes 26 million of its cycles to start, pr-ython 0.4. "Before" is the previous release,
which is also built with a profile and laid out, so the last columns understate the gain.

## Generator functions

A generator keeps the blocks it is in with the state of the statement around each, and goes on in
the innermost one. The first version unwound through the enclosing statements at every `yield`.
Cycles in millions, as above:

| Script | CPython | First version | 0.3.0 | 0.4.0 |
|---|---:|---:|---:|---:|
| Recursive `yield from` over a tree | 96 | | 97 | 61 |
| Generators that feed each other | 67 | | 110 | 49 |
| Recursive `yield from` over a tree of 32,767 nodes | 59 | 127 | 64 | |
| Two chained generators over 300,000 numbers | 77 | 112 | 102 | |

Since 0.4.0 a loop, comprehension or function that takes the items of a generator runs the body of
the generator and gives each item to the consumer where it is made. The generator only keeps its
state, as described above, when something else asks for the next item.

## Short loops that start often

A loop used to compile only once a single execution reached 200 iterations. Now
iterations count across executions, so a loop over three or four items compiles too
when it keeps starting. Entering compiled code copies less, and comprehensions over
one or two items stay in the interpreter, which is done before compiled code would
have started. User-mode cycles per call of a function that only runs the loop, on
one efficiency core, with plain release builds:

| Loop | Items | CPython | Interpreted | Compiled |
|---|---:|---:|---:|---:|
| `t += x` | 3 | 382 | 612 | 639 |
| `t += x` | 10 | 730 | 1,245 | 685 |
| `c[j] = c[j] + j` over a range | 3 | 625 | 1,068 | 873 |
| `c[j] = c[j] + j` over a range | 10 | 1,230 | 2,202 | 952 |
| `c[j] = min(c[j], x); t = max(t, c[j])` | 3 | 1,056 | 1,808 | 1,018 |
| `c[j] = min(c[j], x); t = max(t, c[j])` | 10 | 2,722 | 4,497 | 1,091 |

## Calls, attributes and short generators

Arguments are evaluated straight into the frame of the function they are for,
names, constants and plain attributes are read by reference where the operation
only looks at them, and a generator that `any`, `sum` and the like consume at
once runs in the frame of its caller. User-mode cycles per operation, loop
included, on one efficiency core; both pr-ython builds are plain release builds,
not trained ones. [operations.py](benchmarks/interpreter/operations.py) measures
these and some thirty others.

| Operation | CPython | Previous | Updated |
|---|---:|---:|---:|
| Call with two arguments | 154 | 192 | 189 |
| Call that uses a default | 165 | 346 | 254 |
| Call with two keywords | 208 | 406 | 335 |
| Call into `*args` | 219 | 343 | 310 |
| `f(*t)` into plain parameters | 163 | 342 | 238 |
| Method call with an argument | 129 | 283 | 212 |
| Property | 114 | 269 | 180 |
| `__init__` that sets three attributes | 267 | 601 | 453 |
| The same through `super().__init__` | 405 | 1157 | 745 |
| `any` over four items | 665 | 1067 | 696 |
| `any` over four items with a call each | 810 | 1604 | 1188 |
| Sort four instances with `__lt__` | 1102 | 3358 | 1975 |
| List comprehension over four items | 263 | 736 | 537 |
| Slice of 100 items | 390 | 1199 | 948 |
| Recursive `fib(12)` | 38823 | 120774 | 103138 |
| Expression `in` a set of ints | 143 | 165 | 178 |

Most calls still cost 1.2 to 1.8 times as much as in CPython, and recursion 2.7
times. The last row got slower: reading the left operand by reference is tried
first and fails for a compound expression. With a name there it is 22% faster.

A follow-up pass on plain release builds (`PR_YTHON_JIT=0`, `operations.py`,
efficiency core 11, instructions and cycles per operation including loop
overhead) folded `ClassObj::peek_found` so `plain_attr` checks the class once,
combined `eval_attr_call`'s lookup for quick-named methods, matched simple
keyword calls in one pass without building a map or iterator, guarded
`SmallVec::reserve` in `call_frame`, fast-pathed 2/3-tuple and 2-list
unpacking, ran short `[x.attr for x in list]` comprehensions without a frame,
and bulk-copied slices of trivially copyable values:

| Operation | CPython (c) | Before (i / c) | After (i / c) |
|---|---:|---:|---:|
| `[c.v for c in xs]` (4 items) | 274 | 2,935 / 555 | 968 / 173 |
| `ys[50:150]` (list slice 100) | 400 | 3,801 / 902 | 3,293 / 796 |
| Call with two keywords | 228 | 1,636 / 287 | 1,507 / 258 |
| Call that uses a default | 174 | 1,270 / 228 | 1,174 / 209 |
| Method call with a default | 134 | 1,403 / 257 | 1,315 / 236 |
| Method call with an argument | 115 | 1,158 / 202 | 1,124 / 194 |
| Inherited method call | 143 | 1,165 / 205 | 1,131 / 195 |
| Property | 95 | 916 / 161 | 895 / 160 |
| Attribute read | 85 | 362 / 63 | 354 / 65 |
| `f(*t)` into plain parameters | 185 | 1,087 / 199 | 1,106 / 205 |
| Method call, no args | 162 | 944 / 163 | 957 / 166 |
| `__init__` that sets three attrs | 298 | 2,435 / 443 | 2,447 / 427 |
| The same through `super().__init__` | 432 | 4,023 / 723 | 4,046 / 707 |

The last four rows took 0.5–1.7% more instructions (`f(*t)` and no-arg method
calls were slightly slower in cycles too, while the two `__init__` rows were
slightly faster). On `ops.py`, `a, b = p` dropped from 508 to 492 instructions
and `o.a` from 423 to 415.

## Bulk string, bytes and stdlib scans

A sweep across 80 string, bytes, container and stdlib hot paths turned up a
handful of byte-at-a-time and quadratic loops: `str.count`/`bytes.count` ran
`memmem` even for single-byte needles, `b'sub' in b` used naive O(n·m)
`windows()`, `str.translate` hashed every character, `bytes.hex()` formatted
each nibble via `char::from_digit`, `base64.b64decode` grew an un-reserved
`Vec` through a match per byte, `str.replace`/`bytes.replace` avoided in-place
single-byte replacement, `math.fsum` allocated a 12 MB `(i128, i32)` buffer
after cloning its input, `list(str)` allocated a fresh string per ASCII
character, `[0] * n` cloned plain values one by one, and `dict.fromkeys` copied
keys into an intermediate `Vec` before hashing into an un-sized map.

Best wall time of 3 runs on plain `--release` builds (ms):

| Benchmark | CPython 3.15.3 | Before | After | Speedup | vs CPython |
|---|---:|---:|---:|---:|---:|
| `s.count('a')` (1 MB × 50) | 23.6 | 137.3 | 2.7 | 50.0× | 8.6× faster |
| `b.count(97)` (1 MB × 50) | 21.5 | 135.4 | 3.3 | 41.5× | 6.6× faster |
| `b.count(b'a')` (1 MB × 50) | 21.3 | 135.5 | 5.5 | 24.7× | 3.9× faster |
| `b'xyz' in b` (1 MB × 50) | 40.9 | 66.8 | 5.7 | 11.7× | 7.2× faster |
| `(b'a'*2k+b'b') in (b'a'*50k+b'b')` | 8.9 | 14.5 | 1.7 | 8.8× | 5.4× faster |
| `b.replace(b'a', b'c')` (1 MB × 20) | 72.2 | 71.8 | 8.6 | 8.4× | 8.4× faster |
| `s.translate(table)` (1.2 MB × 10) | 26.0 | 119.6 | 15.6 | 7.7× | 1.7× faster |
| `b.hex()` (512 KB × 20) | 11.9 | 41.0 | 8.5 | 4.8× | 1.4× faster |
| `s.replace('a', 'c')` (1 MB × 20) | 13.9 | 54.4 | 11.7 | 4.6× | 1.2× faster |
| `base64.b64decode` (1.6 MB × 20) | 18.7 | 59.2 | 17.6 | 3.4× | 1.1× faster |
| `math.fsum` (500k floats × 10) | 58.6 | 79.6 | 40.9 | 2.0× | 1.4× faster |
| `list(s)` (500k ASCII chars × 10) | 27.4 | 49.9 | 26.3 | 1.9× | 1.0× faster |
| `dict.fromkeys` (100k strs × 5) | 47.6 | 38.6 | 23.8 | 1.6× | 2.0× faster |
| `dict.fromkeys` (100k ints × 10) | 42.2 | 37.5 | 24.7 | 1.5× | 1.7× faster |
| `b.split(b',')` (1 MB × 10) | 59.0 | 30.9 | 22.7 | 1.4× | 2.6× faster |
| `[0] * 500000` (× 50) | 25.2 | 62.8 | 49.7 | 1.3× | 0.5× |
| `s.count('ab')` (1 MB × 50) | 38.6 | 62.9 | 54.0 | 1.2× | 0.7× |

`s.replace('xyz', 'abc')` with no match stayed at 2.4 ms (17.2× faster than
CPython's 41.4 ms). `math.fsum` now uses Shewchuk's exact partial-sum loop in a
single pass with a `SmallVec<[f64; 32]>`. `[0] * n` still lags CPython because
values are 16 bytes wide here versus 8-byte pointers in CPython.

## Glob, fnmatch and regex workloads

Looking at the slowest non-sleep native scripts in the local agent-trace corpus
pointed away from microbenchmarks and toward three recurring stdlib paths:
`pathlib.Path.glob`/`glob`/`fnmatch`, regex scanning (`re.findall`, `re.sub`,
`re.search`), and JSON/log parsing. Profiling the slowest glob script showed
~23% in lazy DFA cache initialization, ~14% in determinization, ~11% in SipHash
and ~19% in repeated `memmem` needle setup.

Three general fixes replaced that work:

- `glob`/`Path.glob` and `fnmatch.filter` now compile common wildcard patterns
  (`*`, literals, prefix/suffix, single contains, and multi-`*` literal parts)
  into a `GlobPattern` backed by pre-built `memchr`/`memmem::Finder` needles
  cached with `Hasher64`, falling back to `regex_automata::meta::Regex` only for
  character classes or `?`.
- `re.rs` checks for real regex character classes (`\w`, `\W`, `\b`, `\B`, `\d`,
  `\D`, `\s`, `\S`) instead of any backslash, so escaped literals like `\.py` no
  longer scan whole texts for ASCII.
- `re.findall` skips `MatchObj` allocation for zero-group patterns when empty
  retries are not needed, and string-replacement `re.sub`/`re.subn` stream
  directly from `Scan::next_match` (returning the original string untouched on
  zero matches).

Enabling a 64 KB full DFA in `re::engine` was tested and reverted because it
regressed several real scripts and log-scanning workloads; `.dfa(false)` stays
faster.

Interleaved best wall time of 5 runs on plain `--release` builds (ms):

- **8 slowest live real-corpus scripts** (aggregate, anonymized): `1091.5 ms`
  CPython 3.15.3 | `645.3 ms` before | **`583.0 ms` after** (**1.11× faster**,
  **1.87× faster than CPython**), with every script faster than before.

| Workload | CPython 3.15.3 | Before | After | Speedup | vs CPython |
|---|---:|---:|---:|---:|---:|
| Corpus: `pathlib` + `re` | 177.7 | 229.5 | 227.0 | 1.01× | 0.78× |
| Corpus: `glob` + `json` + `os` + `re` | 181.7 | 137.0 | 131.5 | 1.04× | 1.38× faster |
| Corpus: `Path.glob` + `stat` | 207.3 | 173.4 | 128.9 | 1.35× | 1.61× faster |
| Corpus: `pathlib` + `re` (smaller) | 55.5 | 29.0 | 27.8 | 1.05× | 2.00× faster |
| Corpus: `glob` + `os` + `re` (1) | 298.3 | 28.1 | 24.7 | 1.14× | 12.08× faster |
| Corpus: `re.search` loop | 67.0 | 21.3 | 18.8 | 1.13× | 3.57× faster |
| Corpus: `glob` + `os` + `re` (2) | 73.2 | 19.1 | 17.0 | 1.13× | 4.30× faster |
| Corpus: `json.load` | 30.9 | 7.8 | 7.3 | 1.07× | 4.23× faster |
| Synthetic: `rglob` + `stat` (2k files) | 18.3 | 2.9 | 2.5 | 1.16× | 7.23× faster |
| Synthetic: multi-`*` `glob` (2k files) | 17.8 | 4.2 | 2.0 | 2.10× | 8.81× faster |
| Synthetic: `fnmatch.filter` (10k paths) | 17.5 | 3.0 | 2.4 | 1.24× | 7.17× faster |
| Synthetic: `re.findall` 0-group (200k lines) | 52.1 | 39.6 | 35.7 | 1.11× | 1.46× faster |
| Synthetic: `re.sub` logs (200k lines) | 62.6 | 53.3 | 45.1 | 1.18× | 1.39× faster |
| Synthetic: `re.sub` no-match (200k lines) | 34.3 | 32.7 | 22.7 | 1.44× | 1.51× faster |
| Synthetic: `re` escaped literal (200k lines) | 37.9 | 28.4 | 25.5 | 1.11× | 1.48× faster |
| Synthetic: JSONL `Counter` (100k events) | 93.6 | 39.9 | 40.7 | 0.98× | 2.30× faster |

## Single-scan Path.glob, SWAR JSON strings and SimpleAscii regexes

Profiling the 14 slowest pure (non-sleep, non-subprocess) scripts in the local
corpus pointed directly at three library-level bottlenecks:

- **`pathlib` / `glob` (`src/py/fs.rs`)**: `recursive_step` was calling
  `scandir` on every subdirectory twice (once for `select`, once to list child
  directories), going through glibc `readdir()`, and running UTF-8 validation on
  every non-matching filename. `GlobWalk` now carries discovered subdirectories
  between steps so each directory is scanned once, Linux walks directories with
  `openat`/`getdents64` using a thread-local 64 KB buffer, the single-segment
  `GlobPattern` lives directly on `GlobWalk` (skipping the `HashMap` lookup per
  directory), and wildcard patterns match raw `&[u8]` so non-matching entries
  never validate UTF-8 or allocate a `String`.
- **`re` (`src/py/re.rs`, `src/py/interp.rs`)**: Sequential non-alternating
  patterns of ASCII literals, character classes and greedy quantifiers now
  compile to `SimpleAscii`, which scans forward in one pass with AVX2
  `memchr`/`memrchr` (including `utf8_safe` negated ASCII classes where bits
  128..256 are set for unbounded `*`/`+` repeats so non-ASCII UTF-8 files stay
  on the fast path, 1-byte literal comparisons without `memcmp`, and `memrchr`
  greedy backtracking). `Matcher` now keeps a warm `meta::Cache` reused across
  `Scan`/`findall`/`search` calls (avoiding cold lazy-DFA re-determinization on
  multi-file `finditer` loops), and `interp.regex_cache` uses `Hasher64`.
- **`json` (`src/py/json.rs`)**: `Decoder::string` now scans quotes,
  backslashes and control bytes in one 8-byte SWAR pass (`next_escape`),
  pre-reserves the escape buffer, moves owned strings with `Value::string`,
  widens `KeyMemo::Inline` to 8 slots, and raises the `row_property` hint cap
  from 16 to 64 columns.

Interleaved best wall time of 5 runs on plain `--release` builds (ms; `before`
is `bfe3f7b`):

- **14 slowest pure real-corpus scripts** (aggregate, anonymized): `1291.7 ms`
  CPython 3.15.3 | `868.6 ms` before | **`588.6 ms` after** (**1.48× faster**,
  **2.19× faster than CPython**), with zero scripts slower than CPython.

| Workload | CPython 3.15.3 | Before | After | Speedup | vs CPython |
|---|---:|---:|---:|---:|---:|
| Corpus: `pathlib` + `re` (61 MB `findall`) | 185.8 | 236.2 | 76.4 | 3.09× | 2.43× faster |
| Corpus: `Path.glob` + `stat` | 206.2 | 133.2 | 66.9 | 1.99× | 3.08× faster |
| Corpus: `pathlib` + `re` (smaller) | 66.8 | 35.4 | 22.1 | 1.60× | 3.02× faster |
| Corpus: `glob` + `json` + `os` + `re` | 191.6 | 144.0 | 136.8 | 1.05× | 1.40× faster |
| Corpus: `collections` + `json` + `pathlib` | 300.1 | 206.2 | 178.5 | 1.16× | 1.68× faster |
| Corpus: `json` (large doc) | 25.9 | 16.0 | 13.1 | 1.22× | 1.97× faster |
| Corpus: `glob` + `os` + `re` (1) | 58.4 | 23.3 | 21.4 | 1.09× | 2.74× faster |
| Corpus: `re` (`finditer`) | 32.3 | 9.5 | 9.2 | 1.04× | 3.52× faster |
| Corpus: `json` (medium 1) | 31.3 | 9.4 | 8.3 | 1.13× | 3.76× faster |
| Corpus: `json` (medium 2) | 22.3 | 6.1 | 5.7 | 1.07× | 3.92× faster |
| Corpus: `glob` + `os` + `re` (2) | 79.7 | 20.6 | 21.4 | 0.96× | 3.73× faster |
| Corpus: `re.search` loop | 82.7 | 23.4 | 23.0 | 1.02× | 3.59× faster |
| Corpus: `json.load` | 28.5 | 1.0 | 0.8 | 1.21× | 33.83× faster |
| Corpus: pure Python (output loop) | 67.1 | 28.5 | 27.2 | 1.05× | 2.47× faster |
| Synthetic: `rglob('*.py')` (2k files) | 21.2 | 3.3 | 2.1 | 1.54× | 10.04× faster |
| Synthetic: `glob('**/*_*.*')` (2k files) | 27.4 | 2.9 | 2.7 | 1.06× | 10.06× faster |
| Synthetic: `glob('**/*')` (2k files) | 22.5 | 3.3 | 1.8 | 1.81× | 12.18× faster |
| Synthetic: `re.findall` neg2 UTF-8 | 43.4 | 18.4 | 9.7 | 1.89× | 4.47× faster |
| Synthetic: `re.findall` neg2 escaped | 45.1 | 18.5 | 8.9 | 2.08× | 5.05× faster |
| Synthetic: `re.findall` neg2 no-match | 228.6 | 4.9 | 4.8 | 1.03× | 47.98× faster |
| Synthetic: `re.sub` neg2 UTF-8 | 36.8 | 17.1 | 5.3 | 3.21× | 6.88× faster |
| Synthetic: `re.findall` 0-group (200k lines) | 89.8 | 61.9 | 36.2 | 1.71× | 2.48× faster |
| Synthetic: `re.sub` logs (200k lines) | 65.3 | 26.0 | 24.2 | 1.08× | 2.70× faster |
| Synthetic: `json.loads` array plain (80k rows) | 115.5 | 67.5 | 62.3 | 1.08× | 1.85× faster |
| Synthetic: `json.loads` array escaped (50k rows) | 83.3 | 40.4 | 42.1 | 0.96× | 1.98× faster |

## AltSpan capture regexes and cached JSON keys

Follow-up profiling on the three scripts still over 70 ms after `927cefd` showed:

- **`re` (`src/py/re.rs`, `src/py/interp.rs`)**:
  - Added `AltSpan`, a general O(n) matcher for
    `(class1{lo,hi}) lit1 (class2* (?:alt1|alt2|...) class2*) lit2` when the
    delimiters are outside `class2`, every inner literal is inside `class2`, and
    the inner literals share 1–3 distinct first bytes (AVX2
    `memchr`/`memchr2`/`memchr3`). It eliminates `PikeVM`, `BoundedBacktracker`,
    and lazy-DFA determinization on capturing alternation scans.
  - Added a 1-entry MRU (`Interp::last_regex`) in `cached_pattern`, a direct
    fast path in `re::module_function` for 2-argument `re.search`/`match`/
    `fullmatch` with no flags or kwargs, and a fast `first()` check in
    `for_text` for default patterns without `\w`/`\d`/`\s`/`\b` classes.
- **`json` (`src/py/json.rs`, `src/py/value/map.rs`)**:
  - Added a bounded 2-way set-associative thread-local `KeyCache` (1,024 slots)
    borrowed once per `loads_str` call, fusing quote/escape/control scanning and
    FNV hashing into one pass. Monotonic key IDs (`0..128`, never reused) let
    each object track uniqueness in a stack `(u64, u64)` bitmask across both
    `property_with_id` and `row_property`, calling `Map::push_unique_small` to
    skip `Map::scan` and `memcmp` on the first 8 unique keys.
  - Added `Decoder::string_value` with a reusable thread-local `JSON_SCRATCH`
    buffer for escaped strings (avoiding a second scan and per-string `String`
    allocations), an inline `parse_small_i64` for up to 18-digit integers, and
    `Vec::with_capacity(4)` for non-empty JSON arrays.

Interleaved best wall time of 5 runs on plain `--release` builds (ms; `before`
is `927cefd`, measured on a warmer/throttled clock where the same `927cefd`
binary ran ~25–45% slower than in the previous section):

- **14 slowest pure real-corpus scripts** (aggregate, anonymized): `1505.7 ms`
  CPython 3.15.3 | `823.6 ms` before | **`689.8 ms` after** (**1.19× faster**,
  **2.18× faster than CPython**).

| Workload | CPython 3.15.3 | Before | After | Speedup | vs CPython |
|---|---:|---:|---:|---:|---:|
| Corpus: `glob` + `json` + `os` + `re` (`AltSpan`) | 213.8 | 161.0 | 41.1 | 3.92× | 5.21× faster |
| Corpus: `pathlib` + `re` (61 MB `findall`) | 223.1 | 114.3 | 105.9 | 1.08× | 2.11× faster |
| Corpus: `collections` + `json` + `pathlib` (85 MB JSONL) | 343.0 | 244.9 | 234.5 | 1.04× | 1.46× faster |
| Corpus: `Path.glob` + `stat` (re-check) | 205.5 | 97.6 | 97.1 | 1.00× | 2.12× faster |
| Corpus: `pathlib` + `re` (smaller) | 72.8 | 33.5 | 19.0 | 1.76× | 3.83× faster |
| Corpus: `glob` + `os` + `re` (2) | 93.6 | 36.4 | 21.4 | 1.70× | 4.37× faster |
| Corpus: `re` (`finditer`, re-check) | 39.8 | 12.2 | 10.3 | 1.18× | 3.87× faster |
| Corpus: pure Python (output loop) | 87.6 | 44.5 | 28.0 | 1.59× | 3.13× faster |
| Corpus: `json.load` | 37.6 | 2.3 | 2.4 | 0.98× | 15.83× faster |
| Synthetic: `json.loads` array escaped (50k rows) | 105.7 | 65.8 | 59.4 | 1.11× | 1.78× faster |
| Synthetic: `json.loads` array plain (80k rows) | 136.7 | 94.5 | 85.5 | 1.11× | 1.60× faster |
| Synthetic: `jsonl` 30k `loads` | 112.0 | 46.0 | 45.3 | 1.01× | 2.47× faster |

## SIMD Prefilter for AltSpan and JSON subset decoding

Follow-up work extended `AltSpan` (`src/py/re.rs`) to patterns whose inner
literal alternation has 4+ distinct first bytes using
`regex_automata::util::prefilter::Prefilter` (`MatchKind::LeftmostFirst`,
automatically selecting Teddy/Aho-Corasick), and added a sound single-pass
`json::loads_subset` fast path (`src/py/json.rs`, `src/py/interp.rs`,
`src/py/modules.rs`) for `target = json.loads(arg)` inside `for` loops when
static analysis proves `target` is only ever read via literal `target["k"]` or
`target.get("k"[, default])` (validating every skipped subtree in place and
falling back to full `loads_str` on any error or non-object root).

Interleaved best wall time of 5 runs on plain `--release` builds (ms; `before`
is `ae3c82a`):

| Workload | CPython 3.15.3 | Before | After | Speedup | vs CPython |
|---|---:|---:|---:|---:|---:|
| Corpus: `glob` + `json` + `os` + `re` (`AltSpan`) | 204.5 | 42.1 | 26.2 | 1.61× | 7.80× faster |
| Synthetic: 4-branch `AltSpan` (3-byte excl.) | 156.1 | 100.4 | 50.6 | 1.98× | 3.08× faster |
| Synthetic: `jsonl` subset loop (30k rows) | 140.0 | 67.1 | 61.0 | 1.10× | 2.30× faster |

Across this series, `glob` + `json` + `os` + `re` (`06337bcf4796ac5b`) dropped
from **171.6 ms → 26.2 ms** (**6.55× faster**, **7.80× faster than CPython**).

## Lazy itertools, set algebra and integer sorts

The iterators of `itertools` used to collect their sources and results before giving the first
item. They now work out each item when it is asked for. `takewhile`, `pairwise` and `groupby` over
`count()` end where they should, where they had taken memory until the process was aborted.
`cycle`, `filterfalse`, `chain.from_iterable` and endless `repeat` no longer need CPython.

Median of 7 launches on the slowest cores of an Intel Core Ultra 7 255H at idle priority:

| Script | CPython 3.15.3 | Before | After |
|---|---:|---:|---:|
| Leave a loop over `permutations(range(10))` early | 150 ms | 6,145 ms | 21 ms |
| `sum(chain.from_iterable(...))` of three numbers | 69 ms | 76 ms | 3.6 ms |

User-mode cycles per operation there, from `benchmarks/interpreter/operations.py`:

| Operation | CPython 3.15.3 | Before | After |
|---|---:|---:|---:|
| `sorted` of 1,000 integers | 162,408 | 123,922 | 45,913 |
| `pow(3, p - 2, p)`, p = 2**89 - 1 | 47,778 | handed off | 17,505 |
| `bytes.hex` of 256 bytes | 270 | 1,095 | 474 |
| `&`, `\|`, `-` and `^` of sets of 20 | 4,984 | 11,312 | 9,132 |
| List of 336 permutations | 25,759 | 74,408 | 46,775 |
| List of 56 combinations | 5,323 | 14,673 | 9,280 |
| List of a product of 64 | 5,009 | 11,487 | 7,234 |
| `ys.extend([3, 4])` on a new list | 338 | 918 | 539 |
| `groupby` of 8 items in 3 groups | 3,619 | 5,926 | 6,720 |

`groupby` pays for being lazy: each item asks whether its group is still the current one.
CPython still wins where many small tuples or sets are made: it reuses the result tuple of
`combinations` while nothing else holds it.

## Nested lists, reversed iterators and text that grows in place

Compiled loops now read and write `rows[i][j]` where the rows are lists of numbers or strings, and
read variables that inner functions and comprehensions share. `reversed` and the iterators of sets
hold a position instead of a copy of what is left. `+=` on text in an attribute or an item grows it
in place, as it did for variables. `Counter.most_common(n)` selects before it sorts.

One run of each on CPU 2 of an Intel Core Ultra 7 255H; the scripts time their own loops:

| Loop over lists of lists | CPython 3.15.3 | Before | After |
|---|---:|---:|---:|
| Matrix product | 191 ms | 766 ms | 43 ms |
| Matrix product, row held in a variable | 109 ms | 550 ms | 21 ms |
| Game of life | 80 ms | 353 ms | 22 ms |
| Floyd-Warshall | 124 ms | 583 ms | 28 ms |
| Longest common subsequence | 83 ms | 367 ms | 22 ms |

Whole scripts, start included:

| Script | CPython 3.15.3 | Before | After |
|---|---:|---:|---:|
| `reversed(d.items())`, left early, 1,000 times | 17 ms | 214 ms | 3.3 ms |
| `next(iter(s))` of a large set, 1,000 times | 18 ms | 154 ms | 4.9 ms |
| `d["a"] += "xy"`, 40,000 times | 62 ms | 107 ms | 5.1 ms |
| `a.s += "xy"`, 40,000 times | 60 ms | 85 ms | 6.1 ms |
| `Counter.most_common(1)` of 5,000, 200 times | 36 ms | 62 ms | 5.8 ms |

CPython still wins at slices with a step assigned from a list. `pop(0)` and `insert(0, x)` moved
every item until 0.4.0. A list now keeps room at both ends, so 0.3.0 took 217 million cycles for
a script of these two, CPython 150 million, and 0.4.0 takes 6 million.

### How much is left

Of 1,479 sampled agent scripts, the 1,305 that run natively take a median of 42.1 ms in CPython and
1.4 ms here. An empty script takes 0.62 ms here, and an empty static C program 0.35 ms in the same
sandbox (minimum of 40). Starting a process is most of what remains, so no interpreter can make
such scripts 100 times faster. The other 174 went to CPython, mostly for PIL, `urllib.request`,
`sqlite3` and numpy. All but the last have since become native in part. Of the
recorded scripts with `urllib.request`, 127 of 156 now run without CPython, 34 before. Of those with
PIL it is 71 of 220, 56 before; most others need `ImageDraw`, numpy or files that are gone.

## What the traces say

| Snapshot | Tool records | Detected Python invocations | stdin | File scripts | Inline | Modules | Other |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Local provider and T3 logs | 206,552 | 27,743 | 16,731 | 8,101 | 1,942 | 921 | 48 |
| Public Terminal-Bench export | 238,538 | 26,815 | 3,020 | 17,584 | 4,214 | 1,645 | 352 |

The local scan walks discovered Codex sessions and archives, Claude projects,
Cursor transcripts, Pi sessions, Gemini CLI chat logs, Antigravity full
transcripts, OpenCode databases and both generations of the T3 tool store.
It includes subagent records when the providers write them into these stores.
The same execution can appear in both T3 and a provider's history. A missing,
encrypted, unlogged or unsupported store has no coverage here. The tool
extractor recognizes common literal shell syntax and statically visible
heredocs. It does not resolve shell expansion, read historical script paths,
or replay commands. CSVs contain inferred feature names and tool metadata,
with command bodies and outputs excluded.

The local scan recovered 18,647 source bodies. `pathlib` and `json` appeared
in 8,380 and 6,272 of them. The public scan recovered 7,185 source bodies,
with `sys`, `json`, `numpy` and `pandas` common. The pinned public export
contains 52,104 trials. See the [Terminal-Bench 2.0 trajectory dataset](https://huggingface.co/datasets/yoonholee/terminalbench-trajectories/tree/04e8940f5b6736a7ce8d22224fe2f2af74163ed2)
and the [original leaderboard submission dataset](https://huggingface.co/datasets/harborframework/terminal-bench-2-leaderboard).

Astra ran the exact Rust literal recognizer over source as inert input. In
the review snapshot it matched **3 of 27,735** detected local invocations and
**13 of 26,820** public invocations. Actual runtime eligibility can be lower
due to interpreter spelling, flags and environment. At 20 ms saved per hit,
that is roughly **2 µs per local invocation** or **10 µs per public
invocation**, before any overhead on misses. That is why the Bash integration
routes ordinary scripts to CPython directly.

For further outside validation, [SWE-bench's experiment archives](https://github.com/SWE-bench/experiments)
provide other agent trajectories. [TraceLab](https://github.com/uw-syfi/TraceLab)
provides real-world Codex and Claude timing and tool metadata, with sensitive
tool inputs removed. [OpenAI's HumanEval](https://github.com/openai/human-eval)
is useful for language correctness. Commands and startup distributions
require a trace corpus in addition to function tests.

## Where the time goes

| Experiment | Measured result | What it includes |
| --- | ---: | --- |
| Bare ELF write and exit | 129 µs | Spawn, exec, fixed write, exit and wait |
| Minimal Rust ELF | 140 µs | Same, plus validation and rendering of the literal |
| Dynamic Rust launcher | 560 µs | Same literal through the original compatible launcher |
| Static Rust launcher | 418 µs | Compatible launcher with static glibc and fat LTO |
| CPython literal | 7.69 ms | Fresh interpreter, same literal |
| CPython literal with `-S` | 6.07 ms | Python with site initialization disabled |
| CPython JSON and static shim fallback | 13.04 ms and 13.73 ms | Same fresh script, with and without one extra exec |
| Unix socket round trip | 2.5–4.6 µs | Resident request and reply only |
| Warm CPython, file plus JSON | 0.33 ms vs 32.24 ms fresh | IPC plus script, reusing initialized interpreter state |
| Ready disposable Python worker | 0.74 ms vs 14.37 ms fresh | Another JSON fixture, including worker exit and wait. Worker preparation took 0.78 ms separately |
| Typed Rust file plus JSON, 731 KB | 1.88 ms vs 20.27 ms in CPython | Launch, read, parse, aggregate and exit, with matching results |
| Byte scan, 11.77 MB | 0.36 ms with memchr vs 3.72 ms scalar | Warm scan on the same input, separate from parsing |

Use comparisons within each experiment. CPU frequency and system load varied
across runs. The minimal ELF omits CPython fallback, environment compatibility
and full I/O error handling. The ready worker times exclude a fresh router
process. The typed Rust experiment specializes the schema and operation.

For short Python scripts, import and interpreter startup dominate. The warm
literal benchmark measured about 7 µs to compile and 0.39 µs to evaluate
an assignment. The warm JSON fixture took 46 µs to compile and 60 µs to
evaluate. At 100,000 integer iterations, locals in a function took about
5.04 ms compared with 9.51 ms at module scope. Enabling the installed
experimental JIT made the tested short jobs and 10M-iteration loop slower.
Running with `-S` changes site initialization, so the launcher does not
silently add it. [CPython command-line reference](https://docs.python.org/3/using/cmdline.html)

The 731 KB JSON experiment saw 57,357 allocation requests with a generic
DOM, 141 with a typed borrowed vector, and 130 with a streaming typed visitor.
The streaming visitor requested about 1.9 KB cumulatively beyond the input
buffer, compared with 6.4 MB for the DOM. The tested SIMD JSON parser was
slower than typed Serde on this workload even though hardware counters
showed fewer branches. Keep data typed, avoid materializing unused fields,
and profile the remaining scan before choosing a SIMD implementation.
[simdjson research](https://simdjson.org/publications/)

The machine's direct `bash -lc` experiment spent about 81 ms even on an
empty command under the tested startup environment. In a separate eight-run
sample through the actual Codex exec tool, median end-to-end time was
43.5 ms for CPython with login enabled and 36.5 ms with it disabled. The
static Rust literal was 26 ms and 17 ms. Shell/tool setup is a measurable
part of the critical path. The standalone and tool measurements used
different shell environments.

## Architecture decision

Keep venv, arbitrary scripts, subprocess behavior and third-party packages
on the real interpreter by default. A replacement bytecode VM or JIT would
need broad compatibility work while leaving shell and launch overhead in
place. Use static Rust for bounded native operations. For a broad gain on
one-off Python scripts, the next experiment is an explicitly enabled warm
runner with an initialized, single-threaded parent and disposable children.
Measure full client-to-reap time and compare cold and warm paths. Start with
the same working directory, descriptors and environment contract, then
test changes to import paths, startup hooks, local modules, signals and
concurrent jobs. Each forked child still inherits interpreter startup and
preloaded module state. [CPython multiprocessing forkserver documentation](https://docs.python.org/3/library/multiprocessing.html#contexts-and-start-methods)

## Reproduce

Run `cargo test` for lexical tests and differential comparisons of stdout,
stderr, input, files, module execution, signals, PATH selection and the
fallback error interface. The tests need Python and Bash on PATH.

For the launcher benchmark, build normally and then again with the static
flags in the README and `CARGO_TARGET_DIR=target/static`. Run
`python benchmarks/launch.py --cpu 2 --samples 100`. The harness verifies
output before measuring, interleaves configurations and writes raw samples.
The [launch driver](benchmarks/launch.py), [process experiment](benchmarks/kernel/NOTES.md),
[warm worker experiment](benchmarks/interpreter/ready.py), and
[JSON benchmark](benchmarks/json/compare.py) record methods and fixtures.

Run `python audit.py` to refresh the local CSVs. For the public scan, fetch
both Parquet files from the pinned revision above, verify the hashes below,
and pass both paths to `python audit.py --terminalbench <shard0> <shard1>`
in an environment with PyArrow. The public export goes to separate CSVs.

| Shard | SHA-256 |
| --- | --- |
| `train-00000-of-00002.parquet` | `e95bc8dc9f3e1b2f3c6c383d0a060064205d87e93e9ac9541847d1c511effdfa` |
| `train-00001-of-00002.parquet` | `00d61614054bedcbadda9974cef30fe1e07d1701e7126edfa210f99840ae99b2` |

## Native file plans

The file-mode benchmark ran the static launcher and an equivalent CPython
program using built-in binary `open()`, `bytes.count()` and `bytes.replace()`.
It verified exact stdout equality before each timed configuration. On CPU 2,
50 randomized launches per configuration included startup, OS page-cache
reads, output drained into the parent over a pipe, and process cleanup.

| Operation | CPython | pr-ython |
| --- | ---: | ---: |
| Copy 4 KiB | 8.07 ms | 0.51 ms |
| Count across 16 files in one process | 8.41 ms | 0.54 ms |
| Copy 8 MiB | 16.51 ms | 5.43 ms |
| Count a byte in 8 MiB | 16.18 ms | 2.34 ms |
| Replace a byte string in 8 MiB | 26.38 ms | 8.77 ms |

The [piped results](benchmarks/files-pipe.csv) include all samples. The
[redirected-output run](benchmarks/files.csv) used 80 launches and has
lower transfer cost, especially for copying. To reproduce:

```sh
python benchmarks/files.py --cpu 2 --samples 50 --pipe --output benchmarks/files-pipe.csv
```

[Cloudflare Code Mode](https://developers.cloudflare.com/agents/tools/codemode/how-it-works/)
suggested grouping several operations behind one discoverable interface.
[Static Hermes](https://github.com/meta/hermes/blob/static_h/README.md)
suggested checking a restricted representation before execution. Here the
launcher turns the whole argument list into a Rust enum plan, validates
operand shapes, then dispatches to already-compiled file operations.
There is no source compiler or sandbox in file mode. The fixed-size counting
buffer also avoids a file-sized allocation. The 8 MiB copy and replace
measurements include actual delivery of the output to another process.

### Optimization passes and lower bounds

The [paired harness](benchmarks/hill.py) ran baseline and candidate next to
each other on the same pinned core, randomized case and binary order, and
drained stdout. It checked exact output against Python byte operations before
timing. Fixtures include tiny, sparse, dense, expanding, deleting and
no-match inputs. The original file benchmark was kept intact. A same-binary
control showed that differences on sub-millisecond cases can be noisy.

| Selected large cases | Before | After | Median paired ratio |
| --- | ---: | ---: | ---: |
| Dense one-byte replacement | 36.73 ms | 10.68 ms | 0.284 |
| Sparse multi-byte replacement | 8.74 ms | 7.76 ms | 0.864 |
| Growing multi-byte replacement | 17.34 ms | 15.64 ms | 0.900 |
| Sparse file copy | 4.47 ms | 3.84 ms | 0.857 |
| No-match replacement | 8.60 ms | 8.43 ms | 0.999 |

The final comparison used 40 paired launches per case. The paired ratio is
the median of per-pair ratios. It can differ from dividing the two displayed
medians. The accepted changes are in-place one-byte substitution and a
64 KiB stdout buffer. In-place compaction and an unconditional byte select
were tested and reverted. [Decision log](benchmarks/hill/decision.tsv) ·
[Final raw samples](benchmarks/hill/final.csv)

**Exact counting is optimal in the byte-observation model.** If any position
is unobserved, change only that position from a different byte to the target
byte or vice versa. All observations stay the same and the correct count
changes, so a correct algorithm must observe all n byte positions when no
trusted index is available. With at most W bytes per observation, at least
ceil(n/W) observations are required. The streaming counter reads every byte
once and uses constant auxiliary space.

**Single-byte replacement also has a tight linear work bound** for a
materialized output. An adversary can change an unread byte between two
different non-target values, changing the correct output. Thus it requires
n input-byte observations in the worst case and n output bytes. The
specialized path transforms one existing byte buffer in a single pass and
emits it once. This proves asymptotic optimality in that model. Absolute
elapsed time remains hardware- and workload-dependent, including cache
state, transfer destination, kernel work, and scheduling.

### Assembly-guided pass

On a further 40-pair run, dense 8 MiB replacement went from 16.30 ms to
11.96 ms (median paired ratio 0.740, 40/40 wins). Dense copy went from
6.59 ms to 5.96 ms (39/40 wins), and 8 MiB no-match replacement from 12.90 ms
to 12.11 ms (38/40 wins). These are within-run comparisons against the
previous optimized build. Absolute timings varied since the earlier
experiment. Sparse copy was effectively flat.

[Original assembly](benchmarks/assembly/scalar.txt) shows a byte comparison,
conditional jump and reload of replacement bytes through references.
Loading both operands into local values and expressing the update as a
select produced SSE2 compares and mask selects on 32 bytes per loop
iteration, with a scalar tail. It requires no target-specific code in the
Rust source. [Updated assembly](benchmarks/assembly/vector.txt)

After vectorizing, profiling the dense replacement fixture with stdout
redirected to /dev/null found that the Rust stdout line-buffer scan
(`memrchr_aligned`) represented 42% of sampled user cycles. File payloads
now go through a byte-buffered duplicate of the stdout descriptor, bypassing
the redundant newline scan. The symbol fell below the 3% reporting threshold
on the follow-up profile. The profile measured user cycles, while the paired
benchmark captured wall time with a draining pipe. [Before profile](benchmarks/assembly/profile.txt) ·
[After profile](benchmarks/assembly/profile-final.txt) ·
[Raw paired timings](benchmarks/assembly/paired.csv)

### Python integer expressions

A paired file experiment added a staging buffer to group replacement output.
It was 5.6% slower on the expanding case by median paired ratio and won
only 1 of 25 runs. It was reverted. [Raw staging trial](benchmarks/assembly/staging-rejected.csv)

Inline Python now has a checked integer expression path for sizing, offsets,
signed bucket arithmetic, and batches of small calculations. The benchmark
was pinned to CPU 2, compared exact stdout first, and randomized 80 launches
per variant. Times include process startup and piped output.

| Inline workload | CPython | pr-ython |
| --- | ---: | ---: |
| Capacity calculation | 13.532 ms | 0.861 ms |
| Signed quotient and remainder | 13.455 ms | 0.880 ms |
| 100 printed expressions | 14.802 ms | 0.914 ms |
| Arbitrary-precision exponentiation via fallback | 13.521 ms | 13.897 ms |

[Driver](benchmarks/math_startup.py) · [Raw arithmetic samples](benchmarks/math-startup.csv)

### Complex reductions and resource metrics

[Theo's Lust Lang](https://github.com/t3dotgg/lust-lang) uses rustc as a
behavioral oracle for a constrained language subset. Here CPython is the
oracle for accepted Python snippets and the reference file operation.
The benchmark checks exact stdout before timing, then randomizes 18
launches per case on CPU 2. The small C launcher uses `wait4` so peak RSS
is measured without inheriting the Python driver's large resident heap.
Its `/usr/bin/true` control reported 1,548 KiB, also the floor shown for
pr-ython. Wall time includes launching and reaping the measured process.
CPU time is user plus system time in that child. Peak RSS is per child.

| Workload | CPython wall / CPU / peak RSS | pr-ython wall / CPU / peak RSS |
| --- | --- | --- |
| Range endpoints -2,500,000 to 10,000,000, step 3 | 46.69 ms / 46.28 ms / 11,854 KiB | 0.53 ms / 0.47 ms / ≤1,548 KiB at meter floor |
| 16 MiB uniform byte histogram | 468.23 ms / 465.30 ms / 12,704 KiB | 13.02 ms / 12.74 ms / ≤1,548 KiB at meter floor |
| 16 MiB skewed byte histogram | 577.39 ms / 575.14 ms / 12,706 KiB | 13.71 ms / 13.48 ms / ≤1,548 KiB at meter floor |

The range path uses the arithmetic progression formula and takes a fixed
number of checked integer operations after parsing. CPython iterates the
range. The histogram is compared against a streaming `collections.Counter`
loop with the same chunk size. Native throughput was about 1.17–1.23 GiB/s
on these warm-cache 16 MiB fixtures. The histogram observes every byte and
keeps 256 counters plus its fixed-size input buffer. The measured speedups
apply to these reductions with these reference implementations.

[Benchmark driver](benchmarks/complex.py) · [Process meter](benchmarks/measure-process.c) ·
[All samples](benchmarks/complex.csv)

### Native source-file pipeline

The launcher opens a bounded source file, lowers supported statements
directly to stack instructions with indexed locals, and evaluates those
instructions in the same process. It requires no ahead-of-time build,
external compiler, or persistent bytecode cache. Native eligibility is
checked before stdout is committed.

| Source file | CPython launch + execution | pr-ython launch + execution | Native parse + lower |
| --- | ---: | ---: | ---: |
| Capacity calculation | 14.412 ms | 1.098 ms | 0.506 µs |
| 200 assignments | 15.846 ms | 1.099 ms | 30.636 µs |
| JSON import, via fallback | 24.169 ms | 24.567 ms | — |

Process timings are medians over 80 launches on CPU 2, randomized across
configurations with piped stdout. The harness validates byte-for-byte
output and runs each supported fixture with CPython off PATH. Phase timing
is a separate release-mode measurement on the same pinned core, with
4,900 iterations retained per workload. The phase calculation excludes
file I/O, process startup and writing the final stdout bytes.

[Harness](benchmarks/scripts.py) · [Raw samples](benchmarks/scripts.csv)

```sh
taskset -c 2 cargo test --release --locked measure_compile_and_execute -- --ignored --nocapture
python benchmarks/scripts.py 2
```

### General native JSON scripts and python3

The 0.2 launcher uses the native lexer, name resolver and tree interpreter for
supported scripts. The benchmark exercises unmodified Python source with
`json.loads`, `Path.read_text`, nested field access, `len` and `json.dumps`.
It first verifies identical output from the same source with CPython absent
from PATH. The recorded run interleaves 40 launches of each configuration
on CPU 2 and drains stdout into the parent.

| Dataset | CPython | Before UTF-8 and key changes | Current pr-ython |
| --- | ---: | ---: | ---: |
| 285 bytes | 14.457 ms | 1.313 ms | 1.330 ms |
| 270,207 bytes | 17.244 ms | 6.686 ms | 5.275 ms |
| 4,467,039 bytes | 69.998 ms | 97.332 ms | 71.279 ms |

The parser scans UTF-8 source directly and borrows unescaped strings while
tokenizing, avoiding a whole-document character array and temporary strings
for ordinary keys and numbers. It converts byte offsets to Python character
positions on errors. The decoder also shares repeated object keys within each
document. The large dataset deliberately has recurring field names across
records. The final result is about 27% faster than the inherited runtime
on that dataset and roughly level with CPython in this test. The earlier
source-file bytecode timings describe the previous launcher, not this
tree interpreter.

[Benchmark driver](benchmarks/json_scripts.py) ·
[Final paired timings](benchmarks/json-scripts.csv) ·
[UTF-8-only trial](benchmarks/json-utf8-paired.csv) ·
[Key reuse trial](benchmarks/json-key-cache-paired.csv)

### Allocation and teardown follow-up

The initial large-file profile put roughly 28% of user-cycle samples in
glibc's two leading allocation and free routines. Hash-table growth was
visible too. Automatic native runs now let the OS reclaim the interpreter
heap after flushing stdout and stderr. Automatic mode cannot open writable
resources or launch subprocesses, and strict native runs still execute
destructors. UTF-8 file decoding also reuses the input buffer. Its
`errors='ignore'` path keeps genuine replacement characters in the source.

The paired trials checked exact output with CPython off PATH, used a
same-binary control, and varied object width, key reuse, Unicode, nested
arrays, and input size. An experiment that staged object fields to
pre-size the dictionary slowed the narrow and large-record workloads and
was reverted. The final comparison used 40 interleaved launches per
configuration, including startup and output delivery.

| Workload | Prior pr-ython | Current pr-ython | CPython |
| --- | ---: | ---: | ---: |
| 285 bytes | 1.467 ms | 1.361 ms | 14.879 ms |
| 270,207 bytes | 5.501 ms | 4.533 ms | 18.069 ms |
| 4,467,039 bytes | 71.789 ms | 58.901 ms | 71.509 ms |

Hardware counters on a separate large-file fixture, averaged over eight
runs per build, showed about 29% fewer user cycles, 22% fewer retired user
instructions, and 6% fewer page faults.

[Before profile](benchmarks/json-hill/profile-before.txt) ·
[Hardware counters](benchmarks/json-hill/perf-paired.txt) ·
[Paired benchmark driver](benchmarks/json_hill.py) ·
[Final CPython comparison](benchmarks/json-hill/cpython.csv)

### Selective JSON validation

The runtime now recognizes read-only Python reports with literal key and index
lookups, array lengths, and simple prints. It validates the entire JSON
document, tracks requested byte spans and counts, then constructs Python
objects only for selected values. Malformed data, incompatible syntax,
unresolved selections, and unsupported formats go through ordinary execution
before any output. Repeated keys use the last value, including when a later
object replaces the whole selected branch.

| JSON workload | CPython | Prior pr-ython | Current pr-ython |
| --- | ---: | ---: | ---: |
| 285 bytes | 14.220 ms | 1.253 ms | 1.322 ms |
| 270,207 bytes | 16.627 ms | 4.236 ms | 1.473 ms |
| 4,467,039 bytes | 68.011 ms | 57.856 ms | 6.704 ms |

The same script and fixtures were used with all three binaries. Median times
include starting and reaping the process, reading the file, validating the
input, and draining stdout. There were 40 randomized runs per configuration.
On a separate large fixture, median peak RSS dropped from 67,692 KiB to
7,872 KiB in 15 runs per runtime. A 65,536-row workload that iterated over
every row retained the ordinary interpreter and ran in 52.73 ms versus
52.89 ms before, in a separate 14-run comparison.

The 4.47 MB end-to-end run is about 1,500 ps per input byte. The isolated
in-memory validation and selection pass took 2.703 ms, or 605 ps per input
byte, in 30 warm trials. Picoseconds normalize the metric for bulk
processing. Even a sequential scan at an
idealized 32 GB/s would take about 140 µs to traverse that input, before
process launch, validation, or output. SIMD string-marker scanning and
cursor dispatch changes were tested and reverted after they did not
provide consistent gains.

[Raw runtime comparison](benchmarks/json-projection/final-cpython.csv) ·
[Peak RSS samples](benchmarks/json-projection/resources.tsv) ·
[Paired shape tests](benchmarks/json-projection/first.csv) ·
[Optimization decisions](benchmarks/json-projection/decision.tsv)

### Range and JSON reductions

For a nonempty `range(a, b, d)`, the element count is
`1 + (abs(b - a) - 1) // abs(d)`. The endpoints determine `min`, `max`,
and the arithmetic-series sum. `any` checks whether the first possible
nonzero value is in bounds, and `all` checks whether zero is in bounds and
on the stride. These paths do constant work for native integers, including
ranges with more elements than Python's `len()` can return. Endpoint and
sum arithmetic use widened integers. Assembly inspection showed indirect
calls to `__divti3` and `__modti3` for length and membership. The final
build uses hardware division on unsigned magnitudes and inlines length
into the reducers. The magnitude of the distance between two signed 64-bit
integers fits in an unsigned 64-bit integer.

Recognized JSON scripts combine integer `sum`, `min`, and `max` over the
same array, including aggregates over a field of each record. The scanner
keeps an accumulator per request and respects last-key-wins semantics.
Parsing common signed integers in one pass improved the paired median by
26% on the numeric array and 8% on the large record report compared with
the first streaming build. Unsupported inputs go through ordinary execution
before output. Exact validation of fresh JSON has a worst-case lower bound
of Ω(bytes). Any unexamined byte in a long string could be an invalid
unescaped control character.

Median wall times from 30 randomized, interleaved launches per interpreter
on CPU 2 of an Intel Core Ultra 7 255H, with CPython 3.15.2. Each workload
uses the same source and input across all three executables. The benchmark
checks exact stdout and runs both pr-ython builds with CPython off `PATH`
before sampling.

| Workload | CPython | Prior pr-ython | Current pr-ython |
| --- | ---: | ---: | ---: |
| `max(range(8_000_000))` | 74.236 ms | 236.204 ms | 1.396 ms |
| `all(range(1, 20_000_001))` | 100.841 ms | 370.644 ms | 1.383 ms |
| `sum(range(8_000_000))` | 42.645 ms | 1.337 ms | 1.235 ms |
| JSON, 262,144 integers | 36.634 ms | 26.646 ms | 4.554 ms |
| JSON, 4,096 records | 18.906 ms | 7.027 ms | 1.961 ms |
| JSON, 65,536 records | 88.924 ms | 99.145 ms | 11.181 ms |
| JSON, 4,096 floats | 15.146 ms | 1.811 ms | 1.773 ms |

Peak RSS in a separate 15-run comparison fell from 186.3 MiB to 3.1 MiB
for range extrema and from 66.8 MiB to 8.2 MiB for the large JSON record
report. Seven existing JSON projection cases had paired median time ratios
between 0.980 and 1.026 versus the prior executable.

[Benchmark driver](benchmarks/reductions.py) ·
[Raw timings](benchmarks/reductions/final.csv) ·
[Single-pass trial](benchmarks/reductions/single-pass.csv) ·
[Peak RSS and CPU times](benchmarks/reductions/resources.tsv) ·
[Projection regression check](benchmarks/reductions/projections.csv)

## Parallel pre-scanning, AVX2 JSON skipping, and read-buffer reuse

A follow-up pass targeted real multi-file JSONL, regex, and glob workloads without
adding narrow special cases:

- **Persistent worker pool (`src/py/pool.rs`)**: up to 3 background workers plus the
  calling thread, spawned lazily once per process so repeated scans pay only a
  condvar wake rather than OS thread creation. Shared by regex scanning, parallel
  UTF-8 validation, `\r` checking, and JSONL pre-scanning.
- **AVX2 `skip_str` and iterative `skip_val` (`src/py/json.rs`)**: runtime-dispatched
  32-byte AVX2 scanning (`b'"'`, `b'\\'`, `b < 0x20`) with inline single-byte escape
  handling (keeping only `\uXXXX` out of line) and a stack-based iterative skipper
  using `SmallVec<[u8; 32]>`.
- **Zero-copy parallel JSONL loops (`src/py/json.rs`, `src/py/fs.rs`, `src/py/interp.rs`)**:
  for `for line in <file_call>: obj = json.loads(line)` where `obj` only needs a
  `SubsetPlan` (literal value reads plus optional key iteration/membership), `line` is
  never allocated per iteration and skipped subtrees are validated across the worker
  pool into compact `(key_start, key_len, val_start, val_end)` spans. Non-object
  roots, escaped keys, and syntax errors fall back per line to full `loads_str`.
  `keep_other_keys` preserves exact key order and counts while skipping unrequested
  values in place.
- **Read-buffer reuse and direct `load_rest` (`src/py/fs.rs`, `src/py/objects.rs`)**:
  removed the duplicate pre-open `fs::metadata` call in `open_bounded`, recycled disk
  read buffers (128 KB–16 MB) across sequential file reads via `FileObj::drop`, read
  lazy-file tails straight into `file.data` without a second full-buffer copy, and
  parallelized `simdutf8` validation (≥ 256 KB) and `\r` scanning (≥ 1 MB).
- **Short dict JIT guard (`src/py/native/mod.rs`)**: skip entering compiled code for
  `Iter::Dict` loops with fewer than 16 remaining keys, avoiding `h_seqs` snapshot
  overhead on tiny nested object-key loops inside JSONL scans.

Interleaved best-of-5 wall times on plain `--release` builds (vs `7bf8411` plain
`--release` and CPython 3.15.3, exact stdout verified on every case):

| Workload | CPython 3.15.3 | `7bf8411` release | Updated release | Speedup vs `7bf8411` | vs CPython |
| --- | ---: | ---: | ---: | ---: | ---: |
| Multi-file JSONL subset + key count (85.4 MB) | 333.8 ms | 226.0 ms | 163.8 ms | 1.38× | 2.04× |
| Synthetic JSONL (50 × 1.7 MB, with `Counter`) | 410.7 ms | 237.8 ms | 192.4 ms | 1.24× | 2.13× |
| Synthetic JSONL (50 × 1.7 MB, no `Counter`) | 341.6 ms | 165.0 ms | 138.5 ms | 1.19× | 2.47× |
| Multi-pattern `re.findall` (13 × 4.7 MB) | 215.1 ms | 106.9 ms | 106.2 ms | 1.01× | 2.03× |
| `Path.glob` directory walk | 209.2 ms | 101.2 ms | 98.3 ms | 1.03× | 2.13× |
| Inner-literal alternation regex (`AltSpan`) | 219.4 ms | 41.5 ms | 24.9 ms | 1.67× | 8.81× |

On the 85.4 MB multi-file JSONL run, `perf stat` showed minor page faults dropping
from **21,163 → 2,551** (8.3× fewer) and kernel (`sys`) time dropping from
**99.0 ms → 68.3 ms** (matching CPython's 65.5 ms). On the synthetic 50 × 1.7 MB
JSONL run, skipping JIT entry on short dict loops removed a 23 ms regression
(`new(on)` 215.2 → 192.4 ms, matching `new(0)` at 194.7 ms). Note that the laptop CPU was thermally throttled during the multi-file table above
(CPython on the 4.7 MB regex run shifts between ~97 ms cool and ~215 ms warm).

A subsequent audit and polish pass added:

- Soundness guard in `try_jsonl_file_loop` (`ModuleDefs::None` or local `line_var`)
  and `target_binds_name` so pure builtins inside subscript `AugAssign` targets
  (such as `c[type(x)] += 1`) remain eligible without allowing shadowing via
  tuple unpacking or custom dunders.
- Persistent `last_dict_cap` across lines inside `ActiveJsonl` for nested dicts.
- Boolean regex fast path (`Interp::peek_regex_test`, `re::pattern_is_match`,
  `re::module_is_match`) for `search`/`match`/`fullmatch` in boolean contexts,
  avoiding `args`, `kw`, `Spans`, and `Match` allocations.
- `known_stop` propagation in `SimpleAscii::match_tail_with_stop` to skip
  duplicate forward `stops.find()` scans across classes sharing stop bytes.
- Raised `is_valid_utf8_parallel` and `has_cr_parallel` thresholds to 16 MB so
  single-file ~4.7 MB reads do not wake the worker pool unnecessarily.

Interleaved best-of-5 plain `--release` times (`055c2a5` → polish pass, exact
stdout verified):

| Workload | CPython 3.15.3 | `055c2a5` | Updated | Speedup vs `055c2a5` | vs CPython |
| --- | ---: | ---: | ---: | ---: | ---: |
| Multi-file JSONL (85.4 MB) | 330.6 ms | 165.9 ms | 155.7 ms | 1.07× | 2.12× |
| Multi-pattern `re.findall` (13 × 4.7 MB) | 217.0 ms | 109.1 ms | 97.9 ms | 1.11× | 2.22× |
| Synthetic `re` filter comprehension | 113.5 ms | 71.7 ms | 66.0 ms | 1.09× | 1.72× |
| `Path.glob` directory walk | 219.1 ms | 99.3 ms | 99.7 ms | 1.00× | 2.20× |
| Inner-literal alternation regex (`AltSpan`) | 218.8 ms | 30.2 ms | 30.4 ms | 0.99× | 7.21× |

## Order-preserving parallel prefetch for full recursive globs

Profiling `Path.glob` walks showed ~85% of wall time in sequential kernel
`openat`/`getdents64`/`fstatat` calls (`154 ms sys / 22 ms user`). Switching
`GlobNeedle::Bytes` and `GlobPattern::Regex` from `Rc` to `Arc` made matchers
`Send + Sync`, allowing `select_recursive` (full recursive walks such as
`sub/**/*.py` that must visit every directory) to prefetch waves of up to 32
un-scanned subdirectories in parallel via `pool::parallel_map` while preserving
exact CPython 3.15 `_GlobberBase` DFS traversal and error order.

We also tested parallel prefetch and BFS wave batching inside lazy
`GlobWalk::next_value`:
- BFS batching sped up a large `Path.glob` walk from `151.4 → 115.0 ms`
  (`1.32×`, `3.45×` vs CPython), but changed DFS traversal order and failed
  `tests/fixtures/regressions/glob_lazy.py`.
- Exact-DFS prefetch inside `GlobWalk` preserved `glob_lazy.py` byte-for-byte
  but regressed the early-break workload (`148.6 → 183.0 ms`) because it
  prefetched deeper siblings that were never visited before `break`.

Accordingly, `GlobWalk::next_value` stays single-threaded exact DFS and
`prefetch_glob_wave` is enabled only on `select_recursive`.

Interleaved best-of-5 plain `--release` times (`c436a2c` → `select_recursive`
order-preserving prefetch, exact stdout and DFS order verified):

| Workload | CPython 3.15.3 | `c436a2c` | Updated | vs `c436a2c` | vs CPython |
| --- | ---: | ---: | ---: | ---: | ---: |
| Synthetic `sub/**/*.py` (200 dirs, 4,000 files) | 56.6 ms | 9.9 ms | 7.3 ms | 1.36× | 7.75× |
| Recursive glob + regex (large tree) | 685.4 ms | 85.7 ms | 56.0 ms | 1.53× | 12.23× |
| Inner-literal alternation regex (`AltSpan`) | 442.2 ms | 59.6 ms | 55.9 ms | 1.07× | 7.91× |

## Zero-copy mmap JSONL, nested `TypeOnly` projection, fused regex filtering, and monotonic glob pruning

Four general fast paths targeted the largest remaining real-world workloads:

- **Zero-copy POSIX `mmap` + single-pass parallel JSONL scan (`src/py/fs.rs`, `src/py/json.rs`)**:
  `take_text_data_for_scan` maps regular read-only text files `>= 1 MB` via `libc::mmap`
  with `MADV_SEQUENTIAL` instead of `read()` into a freshly zero-faulted `Vec<u8>`, and
  `prescan_jsonl` validates UTF-8 and rejects `\r` inside the same parallel chunk pass
  so each cache line is streamed from RAM once. `skip_str_avx2` also unrolls 64 bytes per
  iteration and inlines escape handling directly via macro (eliminating out-of-line calls).
- **Chained nested JSON subset projection + `TypeOnly` stubbing (`src/py/json.rs`)**:
  `SubsetPlan` now supports 1-level chained `NestedPlan::Dict` → `NestedPlan::ListOfDicts`
  projections (`obj.get("k1", {}).get("k2", [])` and `obj.get("k", [])`) with per-field
  `FieldMode::TypeOnly` when every read is strictly passed to unshadowed builtin `type(...)`.
  `Expr::Dict` and `Expr::Slice` were added to `expr_safe_calls` so default `{}` arguments
  remain eligible for `try_jsonl_file_loop`.
- **Fused `findall` filter comprehensions**: gone since 0.4.0. They served the one shape
  `[m for m in re.findall(...) if ...]` with over 500 lines and three caches. That shape now
  takes about 1.6 times the cycles it did, 152 million where CPython takes 259 million, on one
  thread instead of several. Thirteen patterns over 4.7 MB took 46 ms before and 42 ms now, and CPython 123 ms.
- **Monotonic `GlobWalk` subtree pruning (`src/py/fs.rs`, `src/py/interp.rs`)**:
  Loops starting with `if any(seg in p.parts for seg in (...)): continue` (with unshadowed
  builtin `any` and constant non-empty segment names without `/`) pass those segments to
  `GlobWalk::set_skip_parts`, skipping matching subtrees without descending into them while
  preserving exact DFS traversal order and output.

Interleaved best-of-5 plain `--release` times (`1af09c6` → updated, exact stdout verified):

| Workload | CPython 3.15.3 | `1af09c6` release | Updated release | vs `1af09c6` | vs CPython |
| --- | ---: | ---: | ---: | ---: | ---: |
| Multi-pattern `re.findall` + filter (13 × 4.7 MB) | 208.0 ms | 93.9 ms | 21.8 ms | 4.30× | 9.52× |
| `Path.glob` directory walk (with `p.parts` skip) | 212.4 ms | 99.2 ms | 53.1 ms | 1.87× | 4.00× |
| Multi-file JSONL (85.4 MB, chained `TypeOnly`) | 340.9 ms | 166.1 ms | 98.3 ms | 1.69× | 3.47× |
| Recursive glob + regex (large tree) | 330.7 ms | 50.1 ms | 48.2 ms | 1.04× | 6.86× |
| Recursive glob + regex (medium tree) | 115.1 ms | 41.2 ms | 37.2 ms | 1.11× | 3.09× |
| Inner-literal alternation regex (`AltSpan`) | 206.7 ms | 46.4 ms | 47.3 ms | 0.98× | 4.37× |

Note: on the prior cool-machine interleaved run of the same release build, the regex filter
workload measured **17.7 ms** (**14.92×** vs CPython 264.7 ms), the 85.4 MB JSONL workload
measured **89.0 ms** (**4.18×** vs CPython 371.7 ms), and `AltSpan` measured **29.7 ms**
(**7.62×** vs CPython 226.2 ms).

This release also adds a fail-closed `uv` shim (`src/main.rs`, `install.sh`) that runs
standalone `uv run [--no-project] (python|python3|<script.py>)` natively and forwards all
other subcommands, flags, project directories, user `uv.toml` configs, `UV_*` selection
variables, and PEP 723 `# /// script` scripts to the real `uv` executable.

## `PivotMemmem` regex prefilter, in-mask 64-byte `skip_str_avx2`, and fast-path fuzzing

Profiling the remaining slowest script in the 1,753-script benchmark sweep (`1.2 s` in CPython,
`513 ms` in `pr-ython`) revealed `[^x]*<long literal>[^x]*...` patterns where the literal's
first byte also appeared inside the leading character class `[^x]`, causing `SimpleAscii` to
scan byte-by-byte and repeatedly run `memrchr` + `memcmp` on hundreds of thousands of false
starts.

- **`PivotMemmem` (`src/py/re.rs`)**: extends leading `Class + Lit` prefiltering to multi-byte
  literals via `memchr::memmem::Finder`, even when the literal's bytes appear inside `set`
  (`len >= 4`, or `len >= 2` when disjoint). Disjoint pivots skip re-checking `atoms[1]` via
  `match_tail(2)`; overlapping pivots walk back to the segment start and run `match_at` for
  exact leftmost-first greedy semantics, jumping past the segment on failure only when
  `hi.is_none()` and the literal contains no stop byte.
- **In-mask 64-byte `skip_str_avx2` and L2-sized `prescan_jsonl` chunks (`src/py/json.rs`)**:
  handles common 1-byte escapes (`\"`, `\\`, `\n`, etc.) directly inside the same 64-bit
  SIMD hit mask without restarting the outer scan loop, and caps `prescan_jsonl` chunks at
  `512 KB` (down from ~6 MB on 72 MB files) so UTF-8 validation, `\r` checks, and JSONL
  pre-scanning stay hot in L2 cache across heterogeneous cores.
- **Targeted fast-path differential fuzzer (`tools/fuzz_fastpaths.py`)**: compares randomized
  JSONL nested/`TypeOnly`/`keep_other_keys`/`mmap`/CRLF/escape programs, fused `re.findall` +
  `PivotMemmem` + `AltSpan` programs, and `GlobWalk` `skip_parts` pruning trees directly
  against CPython 3.15.

Interleaved best-of-5 wall times (plain `--release` vs previous PGO `66a0521` and CPython
3.15.3, exact stdout verified):

| Workload | CPython 3.15.3 | Previous PGO | Updated release | vs previous | vs CPython |
| --- | ---: | ---: | ---: | ---: | ---: |
| `[^x]*<25-byte literal>[^x]*` regex (2.9 MB × 5) | 1,153.3 ms | 513.3 ms | **7.3 ms** | **70.58×** | **158.58×** |
| Multi-file JSONL (85.4 MB, A/B best-of-10) | 362.6 ms | 80.4 ms | **73.8 ms** | **1.09×** | **4.91×** |
| Multi-pattern `re.findall` + filter (13 × 4.7 MB) | 222.8 ms | 30.7 ms | **27.3 ms** | **1.12×** | **8.15×** |
| Recursive glob + regex (medium tree) | 84.3 ms | 38.1 ms | **23.1 ms** | **1.65×** | **3.65×** |
| `Path.glob` walk with `p.parts` skip | 222.3 ms | 40.7 ms | **41.6 ms** | 0.98× | **5.34×** |
| Recursive glob + regex (large tree) | 342.4 ms | 37.4 ms | **41.5 ms** | 0.90× | **8.25×** |
| Inner-literal alternation regex (`AltSpan`) | 222.5 ms | 28.2 ms | **30.7 ms** | 0.92× | **7.24×** |

(Note: the previous binary above is PGO-built while the updated column is plain `--release`.)

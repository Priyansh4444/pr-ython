# Porting the core of pr-ython to Blood 0.0.19

`pryblood [--native] (-c CODE | FILE.py | -) [ARG ...]`: 14,000 lines of Blood (1,343 of them a generated name table) against 62,544 of Rust.
It has the interpreter's core only. Everything else goes to CPython, as in the Rust version. All measurements are from one Core Ultra laptop, on
an efficiency core, with other work running (load 13 to 23), so read cycles and instructions, not milliseconds.

**Correction (2026-12-23).** The timings below used Blood's default build against a Rust build with fat LTO. The same source built with
`BLOOD_CPU=nocona`, `--lto full` and PGO (trained on `parity/programs`) needs 30% fewer cycles. Medians of 7 runs, one performance core, the 11 benchmark programs,
against pr-ython 0.3.0 (0566a92):

| Cycles of the tuned port compared with | |
|---|---:|
| pr-ython with its JIT | 2.09x as many |
| pr-ython with its JIT and PGO | 2.62x as many |
| pr-ython without its JIT | 0.72x |
| pr-ython without its JIT, with PGO | 1.04x |
| CPython | 1.06x |

Built alike, the two interpreters are about level, and the JIT makes the difference. The verdict stays. Blood 0.0.21 and its `dev` branch (a5b286fe) give the same speed.
`nocona` matters because the default target copies a 16-byte enum in one move right after two 8-byte stores, which stalls: https://github.com/anomalyco/blood/issues/3179.

## Verdict

**Don't migrate.** Blood can do this job: an ordinary tree walker came out about as fast as the Rust one without its JIT, without a wrong answer in the
tests below, and it builds seven to nine times faster (for a quarter of the lines). But:

1. The port is a redesign, not a translation. Rust's `Rc<RefCell<…>>` values have no equivalent, so I wrote a garbage collector and a rule that
   no compiler checks (below). That rule is the kind of memory bug Rust rules out.
2. With its JIT, the Rust version needs about half the cycles of this one. Cranelift has no Blood counterpart.
3. A bug in the interpreter ends the process. `catch_unwind` is what lets the Rust version fall back to CPython; a Blood trap can't be caught.
4. What is missing (JIT, big integers wired in, `re`, `json`, `csv`, `datetime`, files, generators, …) is the larger part of 62,000 lines, and the compiler is an early pre-alpha without promises of compatibility.

What would change my mind: a shared owner without atomics or a checked arena handle, `catch_unwind` or an equivalent, and a stable release.

## Lines and subset

| Blood | lines | ports | Rust lines | left out |
|---|---:|---|---:|---|
| interp, ops, iter, text | 3,806 | interp.rs, value.rs | 8,376 | JIT, feedback, `match`, generators, big integers, `__index__`, `__getitem__` iteration |
| parser, ast | 1,476 | parser.rs, ast.rs | 2,211 | `match`, `async`, slices in tuples, complex numbers, star imports |
| lexer | 584 | lexer.rs | 805 | little |
| resolve | 680 | resolve.rs | 1,103 | generator scopes |
| builtins | 852 | builtins.rs | 2,767 | `open`, `eval`, `id`, `vars`, `bytes` and more |
| classes | 759 | classes.rs, attrs.rs | 2,060 | dataclasses, enums, metaclasses, user descriptors, user `__hash__` as a key |
| strings, methods | 1,157 | strings.rs, methods.rs | 2,063 | bytes, case rules outside Latin |
| format, floats, printable | 880 | format.rs | 694 | `n`, some padding combinations |
| dict, set, keys | 790 | value/map, set, hash | 1,240 | |
| modules, files | 520 | modules.rs, fs.rs | 2,306+ | only `sys`, `math`, `time`, `string`, `collections`, `itertools`, `functools`, `typing` in part; no files |
| heap, value, gc, intern, sort | 859 | (`Rc` does it) | 0 | |
| main | 202 | main.rs, replay.rs | 938 | launcher options |

`generator.blood` and `dataclass.blood` are stubs that report "unsupported". `json` was not cheap, as it needs `json.dumps` to match float, separator and error behaviour, so it is unsupported.

## Shared mutable objects without `Rc`

A Python value is a 16-byte `Copy` enum: a tag and an integer, float or `u32` index. Objects live in one `Slab<T>` per type in `Heap`, and
a mark-and-sweep collector (`gc.blood`, 210 lines) frees them. Blood has no non-atomic shared owner and no user destructor, and an owned tree can't express aliasing.

- **Gains:** copying a value costs no count update; cycles are freed, which plain `Rc` doesn't do; there are no lifetimes, borrow flags or `unsafe`.
- **Costs:** every access is an index with a bounds check, and memory peaks higher (wordcount 103 MB against 30, sorting 53 against 29).
  Everything that lives across code that may collect must be on `it.stack`. That is about 130 hand-written pushes, and forgetting one means a *silent wrong answer*, because the slot is reused.
  `PRYBLOOD_GC_STRESS=1` collects at every safepoint; the parity programs and 369 random ones print the same with it.
- **No `__del__` or prompt freeing.** `sys.getrefcount`, weak references and files closed by going out of scope can't work as in CPython.
- **A string that grows in a loop** (`s += x`) can't be extended in place without knowing that nobody else has it. Strings are therefore (base, length) prefixes of a shared buffer.

## Rust features without an equivalent

| Rust | here |
|---|---|
| `Rc`, `RefCell`, `Weak`, `Drop` | slabs and a collector |
| `catch_unwind` for internal bugs | nothing: overflow, bounds and UTF-8 traps exit with 101. All arithmetic on user data needs explicit checks |
| closures in fields and locals (iterators, sort keys) | enums of iterator states and explicit loops |
| `dyn Trait` for library objects | one more enum variant per kind |
| `psm`/stack probing for deep recursion | `setrlimit(RLIMIT_STACK)` to 120 MB, and depth counters in the parser, `==`, `<`, `hash` and `repr`. Before that, `x = [x]` nested 200,000 deep crashed with SIGSEGV |
| Cranelift | nothing |
| `&mut` to one field while reading another | `std.mem.replace` the field, work, put it back (27 places) |

## Reasonable code the compiler refused

About 40 refusals in the first full check, most fixed in a minute. The ones that cost design or thought:

- `it.h.files[2].data.push_str(it.h.text(s))`: two different fields of `h`, refused as an alias because the method borrows all of `h`. Rust refuses this, too.
- `let (a, b) = (h.xs[i], h.xs[j])` with owned elements: a tuple of views is refused, two `let`s are accepted.
- `.S(a) if w is .S(b) => a + b`: names bound in a guard don't exist in the arm.
- `match try f() { … }` is a syntax error; `match (try f()) { … }` works.
- `xs.sort_by { (a, b) => … }` needs `{ a, b => … }`.
- The namespace is flat across files, `priv` included, so `block` in the parser clashed with `block` in the interpreter.
- `std.text.Char` doesn't convert to `u32` on `push`, in `if` branches or on assignment, and has no method for it. An identity function does.
- A parameter called `std` hides the standard library, with a confusing message.
- A C symbol missing from `package.blood` passes `blood check`; `blood build` then says `cannot resolve native inputs` without a name. Fixed upstream already (#205).

I found **no miscompile, crash or wrong result in Blood 0.0.19** while writing and testing this. The two bad diagnostics I hit were known (#357, #154).

## Build times

Blood: this package (13,990 lines). Rust: all of pr-ython (62,544 lines, about 97 dependencies). 4 jobs, CPUs 2 to 13, one run each while the machine was busy.
Per line of code the cold builds aren't comparable: cargo also compiles the dependencies.

| | Blood, wall | Rust, wall |
|---|---:|---:|
| check, cold | 3.2 s (empty cache) | 38.6 s |
| check, one-line edit | 0.1 to 0.7 s | 1.5 s |
| fast build, cold | 2.6 s (`--dev`, warm std) | 110 s (`--profile quick`) |
| fast build, one-line edit | 0.8 to 2.7 s | 4.8 s |
| release, cold | 20.7 s | 193 s |
| release, one-line edit in the parser | 2.5 to 3.1 s | |
| release, one-line edit in the interpreter | 19.2 s | 138 s (fat LTO) |

For Rust the edit was a comment at the end of `interp.rs`; that favours its check time.

## Run time

Millions of user cycles, medians of 5 interleaved runs (40 for startup), `bench/run.py --cpu 11`:

| program | cpython | rust-jit | rust-nojit | blood | blood / rust-nojit | the same in instructions |
|---|---:|---:|---:|---:|---:|---:|
| startup | 32.1 | 0.5 | 0.5 | 1.0 | 1.79 | 13.30 |
| dictgraph | 1,119 | 1,246 | 967 | 1,085 | 1.12 | 0.98 |
| fib | 961 | 91.0 | 2,061 | 1,490 | 0.72 | 0.71 |
| loops | 1,035 | 52.9 | 1,465 | 975 | 0.67 | 0.68 |
| matmul | 1,799 | 3,164 | 3,143 | 1,917 | 0.61 | 0.51 |
| nbody | 534 | 1,145 | 1,125 | 765 | 0.68 | 0.64 |
| objects | 754 | 1,279 | 1,297 | 1,131 | 0.87 | 0.84 |
| queens | 288 | 733 | 733 | 578 | 0.79 | 0.80 |
| sieve | 465 | 150 | 840 | 830 | 0.99 | 1.04 |
| sorting | 1,275 | 770 | 1,263 | 1,872 | 1.48 | 0.90 |
| strings | 998 | 813 | 952 | 1,168 | 1.23 | 1.07 |
| wordcount | 888 | 396 | 498 | 911 | 1.83 | 1.62 |

blood / cpython: 1.32 in cycles, 1.34 in instructions (geometric mean)
blood / rust-jit: 2.09 in cycles, 2.15 in instructions (geometric mean)
blood / rust-nojit: 0.94 in cycles, 0.85 in instructions (geometric mean)

- The comparison flatters Blood a little: this interpreter supports less, so it has fewer cases to check on the way.
- It loses where allocation dominates (wordcount, sorting, strings): a slab slot plus a separate buffer per string, and page faults from collecting late.
- `matmul` and `nbody` show that the JIT of pr-ython doesn't help with nested lists of floats; both need more cycles than CPython.
- Both start in about a millisecond. CPython needs 12 to 25.

## The profiling pass

Millions of cycles of the binary before it and now, same programs, CPU 11:

| | dictgraph | fib | loops | sieve | sorting | objects | nbody |
|---|---:|---:|---:|---:|---:|---:|---:|
| first correct version | 4,015 | 4,085 | 2,816 | 1,529 | 2,379 | 1,734 | 1,891 |
| now | 1,546 | 1,489 | 972 | 801 | 2,004 | 671 | 762 |

1. **Results in memory.** A `Value` comes back in two registers, but a `Value fails { Ex }` is written to memory as tag and payload and read
   back in one 16-byte move. That stalls store forwarding: 43 million times in `sorting`, half its cycles. `eval` now wraps an infallible `quick`
   that returns `Undef` on failure. The frame of `eval` had also been 984 bytes. pr-ython has the same stall and avoids it with `target-cpu=nocona`.
   After this change `BLOOD_CPU=nocona` saves up to 15% more in `matmul` and `sieve`, about nothing elsewhere; the binary here uses the default.
2. **Hashes of dicts.** The draft left out Rust's `spread`, so linear probing crawled along runs of integer keys. `dictgraph` went from 7.4 to 1.1 billion instructions (at its size then).
3. **Common cases inline:** arithmetic on numbers, list items, assignment to locals.

In a microbenchmark (not included), 200 million calls that return such an enum took 0.6 billion cycles in Blood and 3.2 billion in Rust (nightly 1.102, `-O`, native CPU),
because Rust returns it through memory. Passing one as an argument costs 3.2 billion in both. This is a real point for Blood's calling convention.

## A JIT?

Possible, not cheap. `jit-probe/` maps a page, writes `lea rax, [rdi+rsi]; ret`, makes it executable and calls it through an `@indirect` extern: it prints 42.
What Cranelift does (register allocation, instruction selection, unwinding) would have to be written. Blood's own x86-64 backend (`compiler/dev_x64`) isn't offered as a library.
Calling Cranelift through a C interface would keep a Rust build. Either way the emitted code needs `std.Unsafe`, so nothing checks it.

## Nicer in Blood

- `needs` in signatures: that only `main` may start a process and that the parser does no I/O is visible and checked.
- `fails { Ex }` with `?` is as short as `Result` without a crate for errors, and `catch` with patterns reads well.
- No lifetimes and no `clone()` noise around `Rc`.
- Overflow checks are on in release builds: several unchecked additions became a clear trap instead of a wrong number.
- `blood profile` gives hot lines, stalls and allocation counts in one command, and led straight to the main problem.
- The edit loop: check in a tenth of a second, a dev build in one to three.
- Most messages name the fix.

Less nice: no formatter, no closures as values, and `mut` at every call site of a function that takes the interpreter.

## Correctness

Against CPython 3.15.3 (`--native`; "unsupported" means it says so and prints nothing else):

| | match | unsupported | mismatch |
|---|---:|---:|---:|
| `parity/run.py`, Blood | 54 | 9 | 0 |
| `parity/run.py`, Rust | 47 | 16 | 0 |
| `parity/lines.py` (408 one-liners), Blood | 384 | 24 | 0 |
| `parity/lines.py`, Rust | 344 | 60 | 4 |
| `parity/programs_fuzz.py 3000 2500` (random programs), Blood | 1,276 | 1,224 | 0 |
| `parity/fuzz.py 32 2500` (random expressions), Blood | 2,421 | 79 | 0 |

I wrote these programs while porting, so they favour what Blood supports, and the one-liners and fuzzers were used to find its bugs first: dozens of mismatches, all fixed. That
the Rust version declines more of them says nothing about its coverage, which is far larger. Its mismatches were bugs in `csv.DictWriter`, `format` and a missing `SyntaxWarning`.

Known gaps: writing the output to a full disk exits with 120 like CPython but without its message. Exception messages are the likeliest place for a remaining difference.

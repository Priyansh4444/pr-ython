# Experiment: the core of pr-ython in Blood

An evaluation of moving pr-ython from Rust to [Blood](https://github.com/anomalyco/blood) (0.0.19 to 0.0.21). **Result: don't migrate.** This directory is
kept as evidence. Nothing in pr-ython builds or uses it.

`pryblood` is an interpreter with a small JIT of its own: 19,294 lines of Blood, against 62,544 lines of Rust at f191362, the version it was ported from.
It hands to CPython what it doesn't support, which is most of the library and generators, dataclasses, `match`, files and integers beyond 64 bits.

| Cycles, geometric mean of 11 programs, one performance core, tuned builds | Tree walker | Flat register code | JIT |
|---|---:|---:|---:|
| compared with CPython 3.15.3 | 1.04x | 0.79x | 0.30x |
| compared with the published pr-ython 0.3.1 | 2.61x | 1.99x | 0.76x |
| compared with pr-ython with #18 | 3.03x | 2.31x | 0.88x |

Below 1 is better for Blood. The lead over #18 is one program, `queens`: without it, #18 is 7% ahead. The gain comes from the design, not the language:
a small register VM written in both was as fast in Rust. The programs were chosen while porting, and the Blood version supports less, so it has less to check on the way.

Of 72 test programs, 59 print what CPython prints, 13 are refused as unsupported and none is wrong.

Why not:

1. The gains can be had in Rust: compile functions that take lists (#19), and register code for what the JIT leaves alone (#25).
2. The JIT is 2,333 lines of hand-written, unchecked machine code for x86-64 Linux only. pr-ython has Cranelift.
3. Blood has no `Rc`, `RefCell` or stored closures. Objects live in slabs behind a garbage collector whose 130 roots are placed by hand, unchecked.
4. A trap ends the process. There is no `catch_unwind`, so a bug in the interpreter can't fall back to CPython.
5. Blood is an early pre-alpha that promises no compatibility before 1.0.

What is better: builds. Checking a one-line edit takes 0.1 to 0.7 s and a cold release build 20 s, for a quarter of the lines and no dependencies (measured before the JIT).

[NOTES.md](NOTES.md) has the design, all measurements and what would change the verdict.

    blood build pryblood.main -o pryblood        # Blood 0.0.21
    CPYTHON=python3.15 parity/run.py             # compare with CPython and target/release/pr-ython
    CPYTHON=python3.15 parity/flat_fuzz.py --calm 1 500   # random programs for the register code
    CPYTHON=python3.15 parity/jit_fuzz.py 1 500           # and for the JIT
    CPYTHON=python3.15 bench/run.py --cpu 2      # needs `perf`

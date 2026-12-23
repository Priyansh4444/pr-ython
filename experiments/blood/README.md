# Experiment: the core of pr-ython in Blood

An evaluation of moving pr-ython from Rust to [Blood](https://github.com/anomalyco/blood) 0.0.19. **Result: don't migrate.** This directory is
kept as evidence. Nothing in pr-ython builds or uses it.

`pryblood` is an interpreter without a JIT: 13,990 lines of Blood, against 62,544 lines of Rust at f191362, the version it was compared with.
It hands to CPython what it doesn't support, which is most of the library and generators, dataclasses, `match`, files and integers beyond 64 bits.

| Cycles, geometric mean of 11 programs, one efficiency core, busy machine | first run | second run |
|---|---:|---:|
| Blood / pr-ython with its JIT | 2.09 | 2.19 |
| Blood / pr-ython without its JIT | 0.94 | 1.00 |
| Blood / CPython 3.15.3 | 1.32 | 1.35 |

Below 1 is better for Blood. The programs were chosen while porting, and the Blood version supports less, so it has less to check on the way.

Of 63 test programs, 54 print what CPython prints, 9 are refused as unsupported and none is wrong.

Why not:

1. The JIT is where pr-ython's speed comes from, and Cranelift has no counterpart in Blood.
2. Blood has no `Rc`, `RefCell` or stored closures. Objects live in slabs behind a garbage collector whose 130 roots are placed by hand, unchecked.
3. A trap ends the process. There is no `catch_unwind`, so a bug in the interpreter can't fall back to CPython.
4. Blood is an early pre-alpha that promises no compatibility before 1.0.

What is better: builds. Checking a one-line edit takes 0.1 to 0.7 s and a cold release build 20 s, for a quarter of the lines and no dependencies.

[NOTES.md](NOTES.md) has the design, all measurements and what would change the verdict.

    blood build pryblood.main -o pryblood        # Blood 0.0.19
    CPYTHON=python3.15 parity/run.py             # compare with CPython and target/release/pr-ython
    CPYTHON=python3.15 bench/run.py --cpu 2      # needs `perf`

# Specifications

Two state machines decide whether pr-ython is *correct* rather than merely fast, and both are too
easy to get wrong by reading: they are about what may happen between any two steps. They are written
in [TLA+](https://lamport.azurewebsites.net/tla/tla.html), and TLC tries every order of events.

| Specification | The question | The code |
| --- | --- | --- |
| [`Handoff.tla`](Handoff.tla) | When may a run still be given to CPython, which starts it again? | `Output`, `Interp::{commit, commit_after}` in `src/py/interp.rs` |
| [`Standing.tla`](Standing.tla) | Where does the interpreter go on when compiled code fails in the middle of nested loops? | `run_loop` in `src/py/native/mod.rs`, `src/py/native/standing.rs`, `Interp::block_from` |

Each has a second configuration, `…Before.cfg`, for how 0.3.0 worked. TLC finds what was wrong
with that in a few steps:

- **An effect happened twice.** The program printed to a stream that refuses output and made a
  directory. The effect came first and the failing write second, so the run went back to CPython,
  which made the directory again. Now the run asks the stream before it does anything that cannot
  be undone, and does not go back after.
- **Compiled code had no way out of a nested loop.** It could only leave at a statement of the
  outer loop, so whatever could fail further in was not compiled, and the loop with it. Now it
  leaves the address of a statement and the positions of the loops around that, from which the
  interpreter goes on there.

Run them with `spec/check.sh tla2tools.jar`, which takes seconds. The jar is on the
[releases page of TLA+](https://github.com/tlaplus/tlaplus/releases).

The specifications say nothing about the code itself. `tests/suite/handoff.rs` runs the programs
of the first against CPython, and `tests/fixtures/native/leaving_nested_loops.py` and
`tools/fuzz_loops.py` do the same for the second.

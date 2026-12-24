"""What the generators of random programs share. Each of them runs as

    python3 tools/fuzz_NAME.py OUT_DIR [--seed S] [--count N]

`tests/suite/differential.rs` compares what the programs do with CPython."""

import argparse
import random
from pathlib import Path


def write_programs(description, program):
    """Writes the programs that `program` makes with one source of random numbers each."""
    parser = argparse.ArgumentParser(description=description, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--count", type=int, default=100)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for number in range(args.count):
        source = program(random.Random(f"{args.seed}/{number}"))
        (args.out / f"{args.seed}_{number:05}.py").write_text(source, encoding="utf-8")

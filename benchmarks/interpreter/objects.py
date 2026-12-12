"""Compare fresh processes on synthetic Python scripts. Run with CPython 3.15.

python3 objects.py PATH_TO_OLD_PR_YTHON PATH_TO_NEW_PR_YTHON --rounds 21
"""

import argparse
import csv
import os
import random
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SCRIPTS = {
    "startup": "print('ready')",
    "short_json": """
import json
rows = json.loads('[{"name":"  Alpha ","size":42},{"name":"Beta","size":137}]')
print([(r["name"].strip().lower(), r["size"]) for r in rows])
""",
    "method": """
class Counter:
    def __init__(self):
        self.total = 0
    def add(self, n):
        self.total += n

c = Counter()
for i in range(100000):
    c.add(i)
print(c.total)
""",
    "construct": """
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

total = 0
for i in range(100000):
    point = Point(i, i + 1)
    total += point.y - point.x
print(total)
""",
    "inherited": """
class Base:
    offset = 3
    def scale(self):
        return self.x * self.factor + self.offset

class Child(Base):
    factor = 5

c = Child()
total = 0
for i in range(100000):
    c.x = i
    total += c.scale()
print(total)
""",
    "wide": """
class Row:
    pass

row = Row()
for i in range(48):
    setattr(row, "field" + str(i), i)
for i in range(100000):
    row.field23 += row.field47
print(row.field23)
""",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=21)
    parser.add_argument(
        "--only", nargs="+", choices=SCRIPTS, help="select a subset of workloads"
    )
    args = parser.parse_args()
    if args.rounds < 1 or sys.implementation.name != "cpython":
        parser.error("use CPython with at least one round")
    commands = {
        "cpython": [sys.executable],
        "before": [str(args.before.resolve()), "--native"],
        "after": [str(args.after.resolve()), "--native"],
    }
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON_", "FASTPYTHON_"))
    }
    rng = random.Random(7493)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["workload", "round", "engine", "wall_ns"])
    with tempfile.TemporaryDirectory() as directory:
        for name, code in SCRIPTS.items():
            if args.only and name not in args.only:
                continue
            path = Path(directory) / f"{name}.py"
            path.write_text(code)
            samples = {engine: [] for engine in commands}
            order = list(commands)
            # Discard the first round. It establishes the reference and warms the file cache.
            for index in range(args.rounds + 1):
                if index:
                    rng.shuffle(order)
                for engine in order:
                    cmd = [*commands[engine], str(path)]
                    start = time.perf_counter_ns()
                    run = subprocess.run(cmd, env=env, capture_output=True, check=True)
                    elapsed = time.perf_counter_ns() - start
                    if not index and engine == "cpython":
                        expected = (run.stdout, run.stderr)
                    if (run.stdout, run.stderr) != expected:
                        raise ValueError(
                            f"{engine} differs on {name}: {run.stdout!r} {run.stderr!r}"
                        )
                    if index:
                        samples[engine].append(elapsed)
                        writer.writerow([name, index, engine, elapsed])
            medians = {
                k: round(statistics.median(v) / 1000, 1) for k, v in samples.items()
            }
            print(name, "median µs", medians, file=sys.stderr)


if __name__ == "__main__":
    main()

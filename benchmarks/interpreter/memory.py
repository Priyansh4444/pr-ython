"""Build one large structure, for measuring how much memory it takes.

    python3 benchmarks/interpreter/memory.py KIND

Without a kind it lists them. Measure the peak from outside, as `/usr/bin/time -f %M` does.
"""
import sys


class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y


KINDS = {
    "nothing": lambda: None,
    "integers": lambda: [i * 1000 for i in range(1_000_000)],
    "floats": lambda: [i / 7 for i in range(1_000_000)],
    "strings": lambda: [f"item {i}" for i in range(500_000)],
    "tuples": lambda: [(i, i + 1) for i in range(500_000)],
    "dict": lambda: {i: i * 2 for i in range(500_000)},
    "string-keys": lambda: {f"key{i}": i for i in range(300_000)},
    "records": lambda: [{"id": i, "name": "x", "size": i * 3} for i in range(150_000)],
    "set": lambda: {i * 7 for i in range(500_000)},
    "grid": lambda: [[0] * 1000 for _ in range(1000)],
    "objects": lambda: [Point(i, i * 2) for i in range(300_000)],
}

if len(sys.argv) < 2:
    print(*KINDS)
else:
    built = KINDS[sys.argv[1]]()
    print(sys.argv[1], built is not None and len(built))

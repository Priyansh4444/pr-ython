"""Time fresh python and python3 shims on varied scalar commands with the caller's environment."""

import argparse
import csv
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path


def program(rng, index):
    x, y, z = (rng.randrange(-100000, 100000) for _ in range(3))
    return rng.choice([
        f"n={x}; k={y}; print('answer', n*k + {z})",
        f"label='Task {index}'; print(label, True, None, {x})",
        f"print(({x} - {y}) * ({z} + 12))",
        f"x={x}\ny={y}\nprint(x,y)\nx=x*y\nprint(x,x+1)",
        f"print('count', {x}, {y}, {z}, False)",
    ])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=501)
    parser.add_argument("--cpu", type=int, default=2)
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or args.rounds < 1:
        parser.error("run under CPython with a positive number of rounds")
    os.sched_setaffinity(0, {args.cpu})
    rng = random.Random(9422)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["workload", "round", "engine", "first_ns", "wall_ns", "minor_faults"])
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        meter = root / "meter"
        source = Path(__file__).with_name("first-output.c")
        subprocess.run(["cc", "-O2", source, "-o", meter], check=True)
        shims = []
        for engine, target in (("before", args.before), ("after", args.after)):
            folder = root / engine
            folder.mkdir()
            for name in ("python", "python3"):
                (folder / name).symlink_to(target.resolve())
            shims.append((engine, folder, os.environ | {"PATH": f"{folder}:{os.environ['PATH']}"}))
        for i in range(-5, args.rounds):
            name = rng.choice(["python", "python3"])
            code = program(rng, i)
            expected = subprocess.check_output([sys.executable, "-c", code])
            rng.shuffle(shims)
            for engine, folder, env in shims:
                cmd = [folder / name, "-c", code]
                result = subprocess.run(cmd, env=env, capture_output=True, timeout=3, check=True)
                if result.stdout != expected or result.stderr:
                    raise ValueError(f"unexpected {engine} output for {code!r}: {result!r}")
                raw = subprocess.check_output([meter, *cmd], env=env)
                first, wall, faults = map(int, raw.split())
                if not 0 < first <= wall:
                    raise ValueError(f"invalid timing for {engine} {name}")
                if i >= 0:
                    out.writerow([name, i, engine, first, wall, faults])


if __name__ == "__main__":
    main()

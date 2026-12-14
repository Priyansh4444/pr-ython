"""Compare two pr-ython binaries with CPython on complete script runs."""

import argparse
import csv
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPTS = {
    "math": "import math\nprint(sum(math.isqrt(i) for i in range(30000)))",
    "paths": (
        "import os\nprint(sum(len(os.path.basename(x)) "
        "for x in ['foo/bar/hi','bar/baz','/tmp/service.sh'] * 10000))"
    ),
    "convert": (
        "import json\nprint(sum(json.loads(s)['n'] "
        "for s in ['{\"n\":4}', '{\"n\":20}'] * 6000))"
    ),
    "hash": (
        "import hashlib\nprint(sum(len(hashlib.sha256(b'alpha').hexdigest()) "
        "for i in range(10000)))"
    ),
    "scalar": "print(sum(i * i for i in range(100000)))",
    "normalize": (
        "print(sum(len(line.strip().lower()) "
        "for line in [' Data.', 'Hello', 'Python  '] * 40000))"
    ),
    "allocate": (
        "points = [[i,i+2] for i in range(40000)]\n"
        "print(sum(p[0] for p in points if p[1]%2))"
    ),
    "json": "import json\nx = json.loads('[1, 3, 2]')\nprint(json.dumps(sorted(x)))",
    "imports": (
        "from pathlib import Path\nimport math, os, sys, json\n"
        "print(math.isqrt(100), os.path.basename('x/y'), "
        "Path(sys.argv[0]).name, json.dumps([2,1]))"
    ),
    "million": "print(sum(i * i for i in range(1000000)))",
    "descending": "print(sum(((i+1)*(i-2) for i in range(900000,-900000,-3)), start=19))",
    "filtered": "print(sum(i * i for i in range(100000) if i % 3))",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--rounds", type=int, default=25)
    parser.add_argument("--only", nargs="+", choices=SCRIPTS)
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or args.rounds < 1:
        parser.error("run under CPython with a positive number of rounds")
    os.sched_setaffinity(0, {args.cpu})
    env = {
        k: v for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON", "FASTPYTHON_"))
        and k not in ("CONDA_PREFIX", "VIRTUAL_ENV")
    }
    env["PATH"] = f"{Path(sys.executable).parent}:/usr/bin:/bin"
    commands = {
        "before": [args.before.resolve(), "--as", "python3"],
        "after": [args.after.resolve(), "--as", "python3"],
        "cpython": [sys.executable],
    }
    rng = random.Random(19129)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["workload", "round", "engine", "first_ns", "wall_ns", "minor_faults"])
    with tempfile.TemporaryDirectory() as folder:
        meter = Path(folder) / "meter"
        subprocess.run(["cc", "-O2", HERE / "first-output.c", "-o", meter], check=True)
        script = Path(folder) / "script.py"
        for name in args.only or SCRIPTS:
            script.write_text(SCRIPTS[name])
            expected = subprocess.check_output([sys.executable, script], cwd=folder, env=env)
            for engine in ("after", "before"):
                cmd = commands[engine]
                for invocation, active in ((cmd, env), ([cmd[0], "--native"], env | {"PATH": ""})):
                    result = subprocess.run(
                        [*invocation, script], cwd=folder, env=active, capture_output=True, check=True
                    )
                    if result.stdout != expected or result.stderr:
                        raise ValueError(f"unexpected output for {engine} {name}: {result!r}")
            for i in range(-3, args.rounds):
                for engine in rng.sample(list(commands), len(commands)):
                    raw = subprocess.check_output(
                        [meter, *commands[engine], script], cwd=folder, env=env
                    )
                    first, wall, faults = map(int, raw.split())
                    if not 0 < first <= wall:
                        raise ValueError(f"invalid timing for {engine} {name}")
                    if i >= 0:
                        writer.writerow([name, i, engine, first, wall, faults])


if __name__ == "__main__":
    main()

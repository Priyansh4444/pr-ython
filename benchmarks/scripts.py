"""Measure parsing, compiling and executing Python source files end to end."""
import csv
import os
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    os.sched_setaffinity(0, {int(sys.argv[1]) if len(sys.argv) > 1 else 2})
    exe = ROOT / "target/static/release/pr-ython"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "PR_YTHON"))
           and k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    sources = {
        "capacity": "blocks = 1024\nsize = 512\nprint(blocks * size + 1024)\n",
        "chain_200": "total = 1\n" + "".join(f"total = total + {i} * 3\n" for i in range(200)) + "print(total)\n",
        "import_fallback": "import json\nprint(json.dumps([3, 7]))\n",
    }
    with tempfile.TemporaryDirectory() as directory:
        fixtures = {}
        for name, code in sources.items():
            script = Path(directory) / f"{name}.py"
            script.write_text(code, encoding="utf-8")
            fixtures[name] = script
            expected = subprocess.check_output([sys.executable, script], env=env)
            assert subprocess.check_output([exe, script], env=env) == expected
            if name != "import_fallback":
                assert subprocess.check_output([exe, script], env=dict(env, PATH=directory)) == expected

        jobs = [(name, engine, [binary, script]) for name, script in fixtures.items()
                for engine, binary in [("CPython", sys.executable), ("pr-ython", exe)]]
        rng = random.Random(41)
        samples = {}
        with (ROOT / "benchmarks/scripts.csv").open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["trial", "workload", "engine", "wall_ns"])
            for trial in range(-5, 80):
                rng.shuffle(jobs)
                for name, engine, args in jobs:
                    start = time.perf_counter_ns()
                    subprocess.run(args, stdout=subprocess.PIPE, env=env, check=True)
                    elapsed = time.perf_counter_ns() - start
                    if trial >= 0:
                        writer.writerow([trial, name, engine, elapsed])
                        samples.setdefault((name, engine), []).append(elapsed)
    for (name, engine), values in sorted(samples.items()):
        print(f"{name:16} {engine:9} {statistics.median(values) / 1e6:.3f} ms")


if __name__ == "__main__":
    main()

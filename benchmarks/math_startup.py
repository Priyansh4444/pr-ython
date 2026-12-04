"""Benchmark Python arithmetic snippets with exact output verification."""
import csv
import os
from pathlib import Path
import random
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
WORKLOADS = {
    "budget": "print((4096 * 256 + 999) // 1000)",
    "buckets": "print(-27 // 8)\nprint(-27 % 8)\nprint(27 % -8)",
    "batch": "\n".join(f"print(({i} * 853 - 210) % 79)" for i in range(100)),
    "bigint_fallback": "print(2 ** 128)",
}


def main():
    os.sched_setaffinity(0, {int(sys.argv[1]) if len(sys.argv) > 1 else 2})
    variants = {"CPython": sys.executable, "pr-ython": ROOT / "target/static/release/pr-ython"}
    trials = [(name, engine) for name in WORKLOADS for engine in variants]
    rng = random.Random(814)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "PR_YTHON"))
           and k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    for code in WORKLOADS.values():
        assert subprocess.check_output([variants["CPython"], "-c", code], env=env) == subprocess.check_output(
            [variants["pr-ython"], "-c", code], env=env
        )
    samples = {trial: [] for trial in trials}
    with (ROOT / "benchmarks/math-startup.csv").open("w", newline="") as stream:
        writer = csv.writer(stream)
        writer.writerow(["trial", "workload", "runtime", "wall_ns"])
        for trial in range(-5, 80):
            rng.shuffle(trials)
            for label, engine in trials:
                start = time.perf_counter_ns()
                subprocess.run([variants[engine], "-c", WORKLOADS[label]], env=env, stdout=subprocess.PIPE, check=True)
                elapsed = time.perf_counter_ns() - start
                if trial >= 0:
                    writer.writerow([trial, label, engine, elapsed])
                    samples[label, engine].append(elapsed)
    for (label, engine), values in sorted(samples.items()):
        print(f"{label:16} {engine:9} {statistics.median(values) / 1e6:.3f} ms")


if __name__ == "__main__":
    main()

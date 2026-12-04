"""CPU, wall-clock latency and peak RSS for checked complex operations on Linux."""
import csv
import os
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
HISTOGRAM = """
import sys
from collections import Counter
bins = Counter()
with open(sys.argv[1], 'rb') as stream:
    for chunk in iter(lambda: stream.read(65536), b''):
        bins.update(chunk)
print(','.join(str(bins[i]) for i in range(256)))
"""


def main():
    os.sched_setaffinity(0, {int(sys.argv[1]) if len(sys.argv) > 1 else 2})
    binary = ROOT / "target/static/release/pr-ython"
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "PR_YTHON"))
           and k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    rng = random.Random(723)
    with tempfile.TemporaryDirectory() as dir:
        meter = Path(dir) / "meter"
        subprocess.run(["cc", "-O2", "-Wall", "-Wextra", str(ROOT / "benchmarks/measure-process.c"),
                        "-o", meter], check=True)
        print("meter floor (wall ns, CPU ns, RSS KiB)", subprocess.check_output(
            [meter, "/usr/bin/true"], text=True, env=env
        ).strip())
        jobs = {}
        for terms in (10_000, 10_000_000):
            code = f"print(sum(range(-{terms // 4}, {terms}, 3)))"
            jobs[f"sum_{terms}"] = [[sys.executable, "-c", code], [binary, "-c", code]]
        for length in (4096, 16 << 20):
            for distribution in ("uniform", "skewed"):
                sample = rng.randbytes(length) if distribution == "uniform" else (b"INFO 200 ok\n" * (length // 12 + 1))[:length]
                path = Path(dir) / f"{length}_{distribution}"
                path.write_bytes(sample)
                jobs[f"hist_{length}_{distribution}"] = [
                    [sys.executable, "-c", HISTOGRAM, path],
                    [binary, "--files", "histogram", path],
                ]
        for label, (python, native) in jobs.items():
            assert subprocess.check_output(python, env=env) == subprocess.check_output(native, env=env), label

        with (ROOT / "benchmarks/complex.csv").open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["trial", "workload", "engine", "wall_ns", "cpu_ns", "peak_rss_kib"])
            cases = [(label, index, cmd) for label, commands in jobs.items()
                     for index, cmd in enumerate(commands)]
            samples = {}
            for trial in range(-2, 18):
                rng.shuffle(cases)
                for label, index, command in cases:
                    metrics = tuple(map(int, subprocess.check_output(
                        [meter, *command], text=True, env=env
                    ).split()))
                    engine = ("CPython", "pr-ython")[index]
                    if trial >= 0:
                        writer.writerow([trial, label, engine, *metrics])
                        samples.setdefault((label, engine), []).append(metrics)
    for (label, engine), results in sorted(samples.items()):
        wall, cpu, memory = map(statistics.median, zip(*results))
        print(f"{label:22} {engine:9} wall {wall/1e6:8.3f} ms cpu {cpu/1e6:8.3f} ms peak RSS {memory:8.0f} KiB")


if __name__ == "__main__":
    main()

"""Compare equivalent range and JSON reports across three executables."""

import argparse
import csv
import json
import os
from pathlib import Path
import random
import statistics
import subprocess
import sys
import tempfile
import time


JSON_HEADER = """import json
import sys
data = json.load(open(sys.argv[1], encoding='utf-8'))
"""
ARRAY_REPORT = JSON_HEADER + """print(sum(data['values']))
print(min(data['values']))
print(max(data['values']))
"""
RECORD_REPORT = JSON_HEADER + """print(sum(row['ms'] for row in data['rows']))
print(min(row['ms'] for row in data['rows']))
print(max(row['ms'] for row in data['rows']))
"""


def workloads():
    yield "range_extrema_8m", "print(max(range(8_000_000)))\n", None
    yield "range_all_20m", "print(all(range(1, 20_000_001)))\n", None
    yield "range_sum_8m", "print(sum(range(8_000_000)))\n", None
    values = [(i * 317) % 8_001 - 4_000 for i in range(262_144)]
    yield "json_integers_256k", ARRAY_REPORT, {"values": values}
    rows = [
        {"id": i, "ms": ms, "name": f"job-{i}", "ok": i % 3 != 0, "tags": ["a", "b"]}
        for i, ms in enumerate(values[:65_536])
    ]
    yield "json_records_4k", RECORD_REPORT, {"rows": rows[:4096]}
    yield "json_records_64k", RECORD_REPORT, {"rows": rows}
    yield "json_floats_4k", ARRAY_REPORT, {"values": [value / 10 for value in values[:4096]]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--samples", type=int, default=20)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    rng = random.Random(478)
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("PYTHON", "PR_YTHON"))
           and key not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    executables = [Path(sys.executable).absolute(), args.before.resolve(), args.after.resolve()]

    with tempfile.TemporaryDirectory(prefix="pr-ython-reductions-") as directory:
        root = Path(directory)
        jobs = {}
        for name, code, data in workloads():
            script = root / f"{name}.py"
            script.write_text(code, encoding="utf-8")
            tail = [script]
            size = 0
            if data is not None:
                fixture = root / f"{name}.json"
                fixture.write_text(json.dumps(data, allow_nan=False), encoding="utf-8")
                tail.append(fixture)
                size = fixture.stat().st_size
            commands = [[exe, *tail] for exe in executables]
            expected = subprocess.check_output(commands[0], env=env)
            native_env = {**env, "PATH": directory}
            for command in commands[1:]:
                actual = subprocess.check_output(command, env=native_env)
                if actual != expected:
                    raise RuntimeError(f"{name}: {command[0]} returned {actual!r}, expected {expected!r}")
            jobs[name] = (size, commands)

        results = {name: [] for name in jobs}
        with args.output.open("w", newline="") as output:
            writer = csv.writer(output)
            writer.writerow(["trial", "workload", "input_bytes", "cpython_ns", "prior_ns", "current_ns"])
            for trial in range(-3, args.samples):
                order = list(jobs)
                rng.shuffle(order)
                for name in order:
                    size, commands = jobs[name]
                    timings = [0] * len(commands)
                    for index in rng.sample(range(len(commands)), len(commands)):
                        started = time.perf_counter_ns()
                        subprocess.run(commands[index], stdout=subprocess.PIPE, env=env, check=True)
                        timings[index] = time.perf_counter_ns() - started
                    if trial >= 0:
                        writer.writerow([trial, name, size, *timings])
                        results[name].append(timings)

    print(f"{'Workload':24} {'CPython (ms)':>13} {'Prior (ms)':>12} {'Current (ms)':>13}")
    for name, timings in results.items():
        cpython, prior, current = (statistics.median(column) / 1e6 for column in zip(*timings))
        print(f"{name:24} {cpython:13.3f} {prior:12.3f} {current:13.3f}   {cpython/current:.1f}x vs CPython")


if __name__ == "__main__":
    main()

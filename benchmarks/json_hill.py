"""Paired native JSON timing with independent input shapes and CPython output checks."""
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

from json_scripts import SCRIPT


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--samples", type=int, default=30)
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    os.sched_setaffinity(0, {opts.cpu})
    rng = random.Random(836)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("PYTHON", "PR_YTHON"))
           and k not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}

    def row(index, width):
        return {f"col-{j}": [index - j, "café 🚀", "line\nquote\""][j % 3] for j in range(width)}

    repeated = [{"id": i, "name": f"row-{i}", "ok": i % 2 == 0, "tags": ["a", "b"]}
                for i in range(65536)]
    cases = {
        "tiny": repeated[:4],
        "records_270k": repeated[:4096],
        "records_4mb": repeated,
        "narrow": [row(i, 1) for i in range(65536)],
        "wide_unicode": [row(i, 13) for i in range(8000)],
        "unique_keys": [{f"field-{i}-{j}": i + j for j in range(6)} for i in range(10000)],
        "numeric_array": [list(range(i, i + 30)) for i in range(12000)],
    }
    with tempfile.TemporaryDirectory(prefix="pr-ython-json-hill-") as directory:
        root = Path(directory)
        script = root / "project.py"
        script.write_text(SCRIPT, encoding="utf-8")
        jobs = {}
        for label, value in cases.items():
            fixture = root / f"{label}.json"
            fixture.write_text(json.dumps({"metadata": {"name": label}, "rows": value},
                                          ensure_ascii=False), encoding="utf-8")
            expected = subprocess.check_output([sys.executable, script, fixture], env=env)
            commands = [[binary.resolve(), script, fixture] for binary in (opts.before, opts.after)]
            for command in commands:
                assert subprocess.check_output(command, env={**env, "PATH": directory}) == expected, label
            jobs[label] = (fixture.stat().st_size, commands)

        results = {label: [] for label in jobs}
        with opts.output.open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["trial", "workload", "json_bytes", "baseline_ns", "candidate_ns"])
            for trial in range(-3, opts.samples):
                order = list(jobs)
                rng.shuffle(order)
                for label in order:
                    size, commands = jobs[label]
                    times = [0, 0]
                    for index in ([0, 1] if rng.randrange(2) else [1, 0]):
                        start = time.perf_counter_ns()
                        subprocess.run(commands[index], stdout=subprocess.PIPE, env=env, check=True)
                        times[index] = time.perf_counter_ns() - start
                    if trial >= 0:
                        writer.writerow([trial, label, size, *times])
                        results[label].append(times)
    for label, pairs in results.items():
        elapsed = [statistics.median(group) / 1e6 for group in zip(*pairs)]
        ratio = statistics.median(b / a for a, b in pairs)
        print(f"{label:15} {elapsed[0]:8.3f} -> {elapsed[1]:8.3f} ms  ratio {ratio:.3f}")


if __name__ == "__main__":
    main()

"""Compare two native builds in randomized pairs against exact byte references."""
import argparse
import csv
import os
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--samples", type=int, default=40)
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    os.sched_setaffinity(0, {opts.cpu})
    rng = random.Random(481)
    cases = [
        ("tiny", 4096, b"item=a\xff\n", b"a", b"b"),
        ("sparse", 8 << 20, b"x" * 4090 + b"TOKEN\n", b"TOKEN", b"fix"),
        ("dense", 8 << 20, b"aaxayaz", b"a", b"b"),
        ("expanding", 8 << 20, b"aa rest ", b"aa", b"expanded"),
        ("deleting", 8 << 20, b"aa rest ", b"aa", b""),
        ("no_match", 8 << 20, b"x" * 64, b"abc", b"z"),
    ]
    with tempfile.TemporaryDirectory(prefix="pr-ython-hill-") as directory:
        jobs = {}
        for label, size, record, old, new in cases:
            data = (record * (size // len(record) + 1))[:size]
            path = Path(directory) / label
            path.write_bytes(data)
            for operation, args, expected in [
                ("replace", ["replace", path, old, new], data.replace(old, new)),
                ("count", ["count", path, old[:1]], f"{data.count(old[:1])}\n".encode()),
                ("cat", ["cat", path], data),
            ]:
                commands = [[executable.resolve(), "--files", *args] for executable in (opts.before, opts.after)]
                for command in commands:
                    assert subprocess.check_output(command) == expected, (label, operation, command)
                jobs[f"{label}_{operation}"] = commands
        ratios = {key: [] for key in jobs}
        with opts.output.open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["trial", "workload", "baseline_ns", "candidate_ns"])
            for trial in range(-2, opts.samples):
                order = list(jobs)
                rng.shuffle(order)
                for workload in order:
                    times = [0, 0]
                    for index in (range(2) if rng.randrange(2) else (1, 0)):
                        start = time.perf_counter_ns()
                        subprocess.run(jobs[workload][index], stdout=subprocess.PIPE, check=True)
                        times[index] = time.perf_counter_ns() - start
                    if trial >= 0:
                        writer.writerow([trial, workload, *times])
                        ratios[workload].append(times[1] / times[0])
        for workload, values in ratios.items():
            improved = sum(value < 1 for value in values)
            print(f"{workload:20} ratio={statistics.median(values):.3f} wins={improved}/{len(values)}")


if __name__ == "__main__":
    main()

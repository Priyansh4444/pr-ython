"""Compare typed pr-ython file operations to equivalent CPython byte operations."""
import argparse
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
REFERENCE = {
    "cat": "import sys; sys.stdout.buffer.write(open(sys.argv[1], \"rb\").read())",
    "count": "import sys; print(open(sys.argv[1], \"rb\").read().count(b'#'))",
    "replace": "import sys; sys.stdout.buffer.write(open(sys.argv[1], \"rb\").read().replace(b'TOKEN', b'fix'))",
    "batch": "import sys; print(*(open(p, \"rb\").read().count(b'#') for p in sys.argv[1:]), sep='\\n')",
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--samples", type=int, default=60)
    parser.add_argument("--pipe", action="store_true", help="Drain stdout into the parent instead of redirecting it to /dev/null")
    parser.add_argument("--binary", type=Path, default=ROOT / "target/static/release/pr-ython")
    parser.add_argument("--output", type=Path, default=ROOT / "benchmarks/files.csv")
    opts = parser.parse_args()
    if opts.cpu is not None:
        os.sched_setaffinity(0, {opts.cpu})
    exe = opts.binary.resolve()
    rng = random.Random(42)
    stdout = subprocess.PIPE if opts.pipe else subprocess.DEVNULL
    samples = {}
    with tempfile.TemporaryDirectory(prefix="pr-ython-files-") as tmp:
        root = Path(tmp)
        trials = []
        for size in (4096, 8 * 1024 * 1024):
            file = root / str(size)
            record = b"header # " + b"a" * 241 + b"TOKEN\r\n"
            file.write_bytes((record * (size // len(record) + 1))[:size])
            for operation, args in {"cat": [], "count": ["#"], "replace": ["TOKEN", "fix"]}.items():
                trials.append((f"{operation}_{size}", [sys.executable, "-c", REFERENCE[operation], file],
                               [exe, "--files", operation, file, *args]))
        small_files = []
        for i in range(16):
            file = root / f"small-{i}"
            file.write_bytes(b"# " * i)
            small_files.append(file)
        trials.append(("count_16_files", [sys.executable, "-c", REFERENCE["batch"], *small_files],
                       [exe, "--files", *(arg for file in small_files for arg in ("count", file, "#"))]))
        runs = []
        for name, python, native in trials:
            assert subprocess.check_output(python) == subprocess.check_output(native), name
            runs.extend(((name, "CPython", python), (name, "pr-ython", native)))
        with opts.output.open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["iteration", "workload", "runtime", "wall_ns"])
            for i in range(-4, opts.samples):
                rng.shuffle(runs)
                for workload, runtime, command in runs:
                    before = time.perf_counter_ns()
                    subprocess.run(command, stdout=stdout, check=True)
                    duration = time.perf_counter_ns() - before
                    if i >= 0:
                        writer.writerow([i, workload, runtime, duration])
                        samples.setdefault((workload, runtime), []).append(duration / 1e6)
    for (workload, runtime), times in sorted(samples.items()):
        print(f"{workload:17} {runtime:9} {statistics.median(times):7.3f} ms")


if __name__ == "__main__":
    main()

"""Benchmark Python JSON source execution, with exact CPython output checks."""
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

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = """import json
import sys
from pathlib import Path
data = json.loads(Path(sys.argv[1]).read_text(encoding='utf-8'))
print(data['metadata']['name'])
print(len(data['rows']))
print(json.dumps(data['rows'][0]))
"""


def main():
    os.sched_setaffinity(0, {int(sys.argv[1]) if len(sys.argv) > 1 else 2})
    exe = ROOT / "target/static/release/pr-ython"
    env = {key: value for key, value in os.environ.items()
           if not key.startswith(("PYTHON", "PR_YTHON"))
           and key not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    rng = random.Random(91)
    results = {}
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        script = root / "project.py"
        script.write_text(SCRIPT, encoding="utf-8")
        jobs = []
        for count in (4, 4096, 65536):
            fixture = root / f"{count}.json"
            rows = [{"id": i, "name": f"row-{i}", "ok": i % 2 == 0, "tags": ["a", "b"]} for i in range(count)]
            fixture.write_text(json.dumps({"metadata": {"name": "fixture"}, "rows": rows}), encoding="utf-8")
            python = [sys.executable, script, fixture]
            native = [exe, script, fixture]
            expected = subprocess.check_output(python, env=env)
            assert subprocess.check_output(native, env={**env, "PATH": directory}) == expected, count
            size = fixture.stat().st_size
            jobs.extend(((count, size, "CPython", python), (count, size, "pr-ython", native)))
            if len(sys.argv) > 2:
                previous = [Path(sys.argv[2]).resolve(), script, fixture]
                assert subprocess.check_output(previous, env=env) == expected
                jobs.append((count, size, "previous pr-ython", previous))
        with (ROOT / "benchmarks/json-scripts.csv").open("w", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(["trial", "records", "json_bytes", "engine", "wall_ns"])
            for trial in range(-3, 40):
                rng.shuffle(jobs)
                for count, size, engine, command in jobs:
                    start = time.perf_counter_ns()
                    subprocess.run(command, stdout=subprocess.PIPE, env=env, check=True)
                    elapsed = time.perf_counter_ns() - start
                    if trial >= 0:
                        writer.writerow([trial, count, size, engine, elapsed])
                        results.setdefault((count, size, engine), []).append(elapsed)
    for (count, size, engine), times in sorted(results.items()):
        print(f"{count:6} records {size:8} bytes {engine:9} {statistics.median(times) / 1e6:.3f} ms")


if __name__ == "__main__":
    main()

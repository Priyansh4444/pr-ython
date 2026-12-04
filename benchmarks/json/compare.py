import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent
BIN = ROOT / "target/release/fastpython-data-bench"
PY_CODE = """
import json, sys
with open(sys.argv[1], "rb") as f:
    rows = json.load(f)
print(sum(r["id"] + len(r["name"]) for r in rows if r["enabled"]))
"""
MODES = ["scalar", "memchr", "dom", "typed", "simd", "simd_fresh"]

def run(argv):
    return subprocess.check_output(argv, text=True, cwd=ROOT).strip()

def warm_python(data, iterations):
    samples = []
    for _ in range(iterations):
        start = time.perf_counter_ns()
        rows = json.loads(data)
        result = sum(r["id"] + len(r["name"]) for r in rows if r["enabled"])
        del rows
        samples.append(time.perf_counter_ns() - start)
    return statistics.median(samples) / 1000, result

def end_to_end(commands, expected):
    m = len(commands)
    samples = {name: [] for name, _ in commands}
    for i in range(20):
        for name, command in commands[i%m:] + commands[:i%m]:
            start = time.perf_counter_ns()
            assert int(run(command)) == expected
            samples[name].append(time.perf_counter_ns() - start)
    return {name: round(statistics.median(v) / 1e6, 3) for name, v in samples.items()}

for n in (16, 4096, 65536):
    data = ROOT / f"records-{n}.json"
    rows = [
        {"id": i, "enabled": i % 3 == 0, "name": f"agent-{i%32}" if i % 32 else 'agent-"escaped"',
         "details": {"labels": ["x", "y"], "weight": i / 31}, "note": "a" * 65}
        for i in range(n)
    ]
    data.write_text(json.dumps(rows, separators=(",",":")), encoding="utf-8")
    expected = sum(r["id"] + len(r["name"]) for r in rows if r["enabled"])
    warm_iterations = 20 if n == 65536 else 60 if n == 4096 else 1000
    print(f"Rows {n}; file bytes {data.stat().st_size}", flush=True)
    for mode in MODES:
        output = run([BIN, mode, data, str(warm_iterations)])
        print(output, flush=True)
        if mode not in ["scalar", "memchr"]:
            assert int(output.split()[-1]) == expected
    med, result = warm_python(data.read_bytes(), warm_iterations)
    assert result == expected
    print(f"{'CPython':>10} {med:>10.1f} us warm", flush=True)
    print("launch + read + parse + aggregate + exit median ms", end_to_end([
        ("CPython", [sys.executable, "-c", PY_CODE, data]),
        *((mode, [BIN, mode, data, "1"]) for mode in ["dom", "typed", "simd_fresh"]),
    ], expected), flush=True)

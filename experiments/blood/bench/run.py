#!/usr/bin/env python3
"""Measure CPython, Rust with and without its JIT, and Blood on bench/programs with `perf stat`.

Usage: bench/run.py [--cpu N] [--runs N] [--out FILE] [NAME-PART ...]
Every round runs each program once with each runtime, in turn, pinned to one CPU. Reports medians."""
import argparse, csv, os, pathlib, statistics, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
PYTHON = os.environ.get("CPYTHON", "python3")  # must be CPython 3.15, not the pr-ython shim
RUST = os.environ.get("PR_YTHON_BIN") or str(HERE.parents[2] / "target/release/pr-ython")
RUNTIMES = {
    "cpython": ([PYTHON], {}),
    "rust-jit": ([RUST, "--native"], {}),
    "rust-nojit": ([RUST, "--native"], {"PR_YTHON_JIT": "0"}),
    "blood": ([str(ROOT / "pryblood"), "--native"], {}),
}
EVENTS = ["instructions:u", "cycles:u", "task-clock"]
ap = argparse.ArgumentParser()
ap.add_argument("--cpu", type=int, default=0)
ap.add_argument("--runs", type=int, default=5)
ap.add_argument("--startup-runs", type=int, default=40)
ap.add_argument("--out", default=str(HERE / "results.csv"))
ap.add_argument("names", nargs="*")
args = ap.parse_args()
BASE = {"PATH": "/usr/bin:/bin", "HOME": os.environ["HOME"], "LC_ALL": "C"}

def measure(command, extra):
    r = subprocess.run(["taskset", "-c", str(args.cpu), "perf", "stat", "-x", ";", "-e", ",".join(EVENTS), "--"] + command,
                       capture_output=True, env=BASE | extra, cwd=HERE / "programs", stdin=subprocess.DEVNULL)
    values = {}
    for line in r.stderr.decode().splitlines():
        parts = line.split(";")
        if len(parts) > 3:
            for event in EVENTS:
                # On hybrid CPUs an event is counted per kind of core, as cpu_core/instructions/u.
                if (event.split(":")[0] in parts[2]) and parts[0].replace(".", "").isdigit():
                    values[event] = values.get(event, 0) + float(parts[0])
    if r.returncode or len(values) != len(EVENTS):
        sys.exit(f"{command}: exit {r.returncode}\n{r.stderr.decode()}")
    return r.stdout, values

jobs = [(p.stem, [p.name], args.runs) for p in sorted((HERE / "programs").glob("*.py"))]
jobs = [("startup", ["-c", "print(1)"], args.startup_runs)] + jobs
rows = []
for name, tail, runs in jobs:
    if args.names and not any(n in name for n in args.names): continue
    got = {r: [] for r in RUNTIMES}; outputs = {}
    for turn in range(runs):
        for runtime, (command, extra) in RUNTIMES.items():
            out, values = measure(command + tail, extra)
            assert outputs.setdefault("all", out) == out, f"{name}: {runtime} printed something else"
            got[runtime].append(values)
    line = f"{name:10}"
    for runtime, all_ in got.items():
        med = {e: statistics.median(v[e] for v in all_) for e in EVENTS}
        rows.append({"program": name, "runtime": runtime, "runs": runs, "instructions": int(med["instructions:u"]), "cycles": int(med["cycles:u"]), "task_ms": round(med["task-clock"] / (1e6 if med["task-clock"] > 1e5 else 1), 3), "cpu": args.cpu})
        line += f"  {runtime} {rows[-1]['task_ms']:9.1f} ms {rows[-1]['instructions'] / 1e6:8.0f} Mi"
    print(line, flush=True)
with open(args.out, "w", newline="") as f:
    w = csv.DictWriter(f, rows[0].keys()); w.writeheader(); w.writerows(rows)

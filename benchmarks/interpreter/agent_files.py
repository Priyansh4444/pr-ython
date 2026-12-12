"""Time fresh automatic launches on synthetic files, checking output against CPython."""

import argparse
import csv
import json
import os
import random
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

SCRIPTS = {
    "launch": "print('ready')",
    "integers": """
values = list(range(20000))
for i in range(200):
    result = sum(values, i)
print(result)
""",
    "mixed": """
values = [1, 1, -8, 1.25, 0.1, 1e16, 1.0, -1e16] * 2500
for i in range(200):
    result = sum(values, i)
print(result)
""",
    "floats": """
samples = (0.03125, 0.001, 1e-8, 2.75, 0.375) * 4000
for i in range(200):
    result = sum(samples, start=0.1)
print(result)
""",
    "extrema": """
samples = [0.03125, 0.001, 1e-8, 2.75, 0.375] * 4000
for i in range(80):
    low = min(samples)
    high = max(samples)
print(low, high)
""",
    "series": """
values = [i * i + 5 for i in range(150000) if i % 3 != 0]
print(len(values), sum(values), values[:3], values[-3:])
""",
    "logs": """
from pathlib import Path
lines = Path("service.log").read_text().splitlines()
print(len(lines), sum(1 for line in lines if "ERROR" in line))
""",
    "grep": """
from pathlib import Path
print(sum(1 for line in Path("service.log").read_text().splitlines() if line.startswith("WARN")))
""",
    "stream": """
with open("service.log") as log:
    print(sum(1 for line in log if "request=7" in line))
""",
    "group": """
from pathlib import Path
counts = {}
for line in Path("service.log").read_text().splitlines():
    tag = line.split(" ", 1)[0]
    counts[tag] = counts.get(tag, 0) + 1
print(sorted(counts.items()))
""",
    "json_rows": """
import json
from pathlib import Path
rows = json.loads(Path("records.json").read_text())
print(len(rows), sum(row["size"] for row in rows if row["ok"]))
""",
    "jsonl": """
import json
from pathlib import Path
total = 0
for line in Path("events.jsonl").read_text().splitlines():
    row = json.loads(line)
    if row["ok"]:
        total += row["size"]
print(total)
""",
    "report": """
import json
from pathlib import Path
rows = json.loads(Path("records.json").read_text())
print(len(json.dumps([r["name"].strip().lower() for r in rows if r["size"] > 30])))
""",
    "tokens": """
from pathlib import Path
lines = Path("service.log").read_text().splitlines()
selected = [line.split(" ", 1)[0].lower() for line in lines if "worker" in line]
print(len(selected), selected[::10000])
""",
    "library": """
import sqlite3
connection = sqlite3.connect(":memory:")
print(connection.execute("select abs(?) + ?", (-42, 8)).fetchone())
connection.close()
""",
}


def fixtures(folder):
    rows = [
        {"name": f" Item {i} Ω ", "size": i % 113, "ok": i % 5 != 0, "id": i}
        for i in range(30000)
    ]
    with (folder / "records.json").open("w") as file:
        json.dump(rows, file, ensure_ascii=False)
    with (folder / "events.jsonl").open("w") as file:
        for row in rows:
            print(json.dumps(row), file=file)
    with (folder / "service.log").open("w") as file:
        for i in range(100000):
            level = "ERROR" if i % 97 == 0 else "WARN" if i % 13 == 0 else "INFO"
            print(
                level,
                f"worker-{i % 12} finished request={i} in {i % 113} ms",
                file=file,
            )
    tool = Path(__file__).resolve().parents[2] / "tools" / "fuzz.py"
    subprocess.run(
        [sys.executable, tool, folder, "--count", "711", "--seed", "0"], check=True
    )
    for name, source in SCRIPTS.items():
        (folder / f"{name}.py").write_text(source)


def run(folder, name, engines, env, rounds, writer):
    path = folder / f"{name}.py"
    rng = random.Random(701)
    samples = {key: [] for key in engines}
    order = list(engines)
    native = {}
    for index in range(rounds + 1):
        if index:
            rng.shuffle(order)
        for engine in order:
            cmd = [*engines[engine], path]
            start = time.perf_counter_ns()
            result = subprocess.run(
                cmd, cwd=folder, env=env, capture_output=True, check=True, timeout=30
            )
            elapsed = time.perf_counter_ns() - start
            if index == 0 and engine == "cpython":
                expected = result.stdout, result.stderr
            if (result.stdout, result.stderr) != expected:
                raise ValueError(f"{engine} differs on {name}")
            if index == 0 and engine != "cpython":
                strict = subprocess.run(
                    [cmd[0], "--native", path],
                    cwd=folder,
                    env=env | {"PATH": ""},
                    capture_output=True,
                    check=False,
                    timeout=30,
                )
                native[engine] = not strict.stderr.startswith(b"error[PRY006]")
                if native[engine] and (
                    strict.returncode or (strict.stdout, strict.stderr) != expected
                ):
                    raise ValueError(f"{engine} native differs on {name}")
                if not native[engine] and strict.stdout:
                    raise ValueError(f"{engine} handed off with output on {name}")
            if index:
                samples[engine].append(elapsed)
                writer.writerow([name, index, engine, native.get(engine, ""), elapsed])
    medians = {k: round(statistics.median(v) / 1e6, 3) for k, v in samples.items()}
    print(name, "ms", medians, "native", native, file=sys.stderr)


def main():
    names = ["fuzz_0_00110", "fuzz_0_00710", *SCRIPTS]
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=11)
    parser.add_argument("--only", choices=names, nargs="+")
    parser.add_argument(
        "--prepare",
        type=Path,
        help="write inputs to a new directory for profiling and exit",
    )
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or args.rounds < 1:
        parser.error("use CPython and at least one timed round")
    if args.prepare:
        args.prepare.mkdir()
        fixtures(args.prepare)
        return
    engines = {
        "cpython": [sys.executable],
        "before": [str(args.before.resolve()), "--as", "python3"],
        "after": [str(args.after.resolve()), "--as", "python3"],
    }
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON_", "FASTPYTHON_"))
        and k not in ("VIRTUAL_ENV", "CONDA_PREFIX")
    }
    env["PATH"] = str(Path(sys.executable).parent) + ":/usr/bin:/bin"
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["workload", "round", "engine", "native", "wall_ns"])
    with tempfile.TemporaryDirectory() as folder:
        fixtures(Path(folder))
        for name in args.only or names:
            run(Path(folder), name, engines, env, args.rounds, writer)


if __name__ == "__main__":
    main()

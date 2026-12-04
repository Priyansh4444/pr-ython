"""Benchmark synthetic text, database, and common Python 3 package workloads."""

import argparse
import csv
import hashlib
import importlib.util
import os
from pathlib import Path
import random
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import time


def workloads(root):
    yield "text_literal_control", "print('ready café')", [], None
    ascii_log = root / "ascii.txt"
    ascii_log.write_bytes(b"2026-12-04 WARN event /request id=123 slow response\n" * 45_000)
    mixed_log = root / "mixed.txt"
    mixed_log.write_text("latence café🚀東京\u2028unité μs\x85" * 80_000, encoding="utf-8")
    text = """import sys
from pathlib import Path
text = Path(sys.argv[1]).read_text(encoding='utf-8')
"""
    yield "text_splitlines_ascii", text + "lines = text.splitlines()\nprint(len(lines), lines[-1])", [ascii_log], None
    yield "text_splitlines_unicode", text + "lines = text.splitlines(True)\nprint(len(lines), repr(lines[-1]))", [mixed_log], None
    yield "text_search_ascii", text + "print(text.find('WARN'), text.rfind('WARN'), text.count('WARN'))", [ascii_log], None
    yield "text_search_unicode", text + "print(text.find('東京'), text.rfind('東京'), text.count('東京'))", [mixed_log], None
    yield "text_replace_join", text + "print(len(' '.join(text.replace('WARN', 'warning').split())))", [ascii_log], None
    yield "text_join_list", "print(len('|'.join(['request', 'complete'] * 100000)))", [], None
    yield "re_extract", text + "import re\nprint(len(re.findall(r'id=([0-9]+)', text)))", [ascii_log], None

    db = root / "logs.sqlite"
    with sqlite3.connect(db) as connection:
        connection.execute("CREATE TABLE event(id INTEGER PRIMARY KEY, severity TEXT, elapsed INTEGER)")
        connection.executemany("INSERT INTO event VALUES (?, ?, ?)", (
            (i, ("info", "warning", "error")[i % 3], (i * 31) % 127)
            for i in range(50_000)
        ))
        connection.execute("CREATE INDEX severity ON event(severity)")
    database = """import sqlite3
import sys
db = sqlite3.connect(sys.argv[1], uri=True)
print(db.execute('SELECT count(*), sum(elapsed) FROM event WHERE severity=?', ('error',)).fetchone())
db.close()
"""
    yield "sqlite_file_aggregate", database, [db.as_uri() + "?mode=ro"], None
    yield "sqlite_file_metadata", """import sqlite3
import sys
db = sqlite3.connect(sys.argv[1], uri=True)
print(db.execute("SELECT name FROM sqlite_master WHERE type=? ORDER BY name", ("table",)).fetchall())
db.close()
""", [db.as_uri() + "?mode=ro"], None
    yield "sqlite_immutable_report", """import sqlite3, sys
db = sqlite3.connect(sys.argv[1], uri=True)
print(db.execute('SELECT count(*) FROM event').fetchone()[0])
print(db.execute('SELECT id, severity, elapsed FROM event WHERE id = ? ORDER BY id', (301,)).fetchall())
db.close()
""", [db.as_uri() + "?mode=ro&immutable=1"], None
    yield "sqlite_immutable_path", """import sqlite3, sys
from pathlib import Path
with sqlite3.connect(Path(sys.argv[1]).as_uri() + '?mode=ro&immutable=1', uri=True) as db:
    print(db.execute('SELECT id, severity FROM event WHERE id = ?', (92,)).fetchone())
""", [db], None
    yield "sqlite_memory_query", """import sqlite3
db = sqlite3.connect(':memory:')
db.execute('CREATE TABLE readings(id INTEGER PRIMARY KEY, site TEXT, measurement INTEGER)')
db.execute('INSERT INTO readings VALUES (?, ?, ?)', (1, 'north', 19))
db.execute('INSERT INTO readings VALUES (?, ?, ?)', (2, 'south', 24))
db.execute('INSERT INTO readings VALUES (?, ?, ?)', (3, 'north', 21))
db.commit()
print(db.execute('SELECT id, site, measurement FROM readings ORDER BY id').fetchall())
db.close()
""", [], None

    csv_path = root / "report.csv"
    with csv_path.open("w", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(["message", "ms"])
        writer.writerows([(f'completed, "{i}" café', i % 300) for i in range(10_000)])
    yield "csv_quoted_report", """import csv
import sys
with open(sys.argv[1], encoding='utf-8', newline='') as source:
    print(sum(int(row['ms']) for row in csv.DictReader(source)))
""", [csv_path], None
    yield "gzip_in_memory", r"""import gzip
import hashlib
data = b'archive file, metadata and descriptions\n' * 20000
print(hashlib.sha256(gzip.decompress(gzip.compress(data, mtime=0))).hexdigest())
""", [], None
    if importlib.util.find_spec("numpy") is not None:
        yield "numpy_vector", """import numpy as np
a = np.arange(131072, dtype=np.int64)
print(int(((a % 127) ** 2).sum()))
""", [], None
    if importlib.util.find_spec("matplotlib") is not None:
        plot = root / "plot.png"
        yield "matplotlib_png", """import sys
import matplotlib.pyplot as plt
fig, ax = plt.subplots(figsize=(5, 3))
ax.plot(['Mon', 'Tue', 'Wed', 'Thu'], [12, 16, 15, 24], color='teal')
ax.set(xlabel='Day', ylabel='Requests')
fig.savefig(sys.argv[1], dpi=100)
plt.close(fig)
""", [plot], plot
    if importlib.util.find_spec("PIL") is not None:
        yield "pillow_transform", """from PIL import Image, ImageOps
image = Image.new('RGB', (512, 256), (50, 100, 150))
image.putpixel((0, 0), (255, 0, 0))
grey = ImageOps.grayscale(image.resize((64, 32)))
print(grey.size, sum(grey.histogram()), grey.getextrema())
""", [], None
    if importlib.util.find_spec("pandas") is not None:
        yield "pandas_groupby", """import pandas as pd
data = pd.DataFrame({'site': ['north', 'south'] * 8192, 'reading': range(16384)})
print(data.groupby('site')['reading'].sum().to_dict())
""", [], None
    if importlib.util.find_spec("yaml") is not None:
        yield "yaml_config", """import yaml
data = yaml.safe_load('pipeline: [fetch, parse, write]')
print(data['pipeline'])
""", [], None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--samples", type=int, default=24)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--match", default="")
    args = parser.parse_args()
    os.sched_setaffinity(0, {args.cpu})
    rng = random.Random(389)
    env = {name: value for name, value in os.environ.items()
           if not name.startswith(("PYTHON", "PR_YTHON"))
           and name not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE"}}
    python = Path(sys.executable).absolute()
    selected = shutil.which("python3", path=env.get("PATH"))
    if selected is None or not os.path.samefile(selected, python):
        raise SystemExit("run with the same python3 that the shims select from PATH")
    with tempfile.TemporaryDirectory(prefix="pr-ython-libraries-") as directory:
        root = Path(directory)
        env.update(MPLBACKEND="Agg", MPLCONFIGDIR=str(root / "matplotlib"), OPENBLAS_NUM_THREADS="1")
        jobs = {}
        for name, source, arguments, artifact in workloads(root):
            if args.match not in name:
                continue
            path = root / f"{name}.py"
            path.write_text(source + "\n", encoding="utf-8")
            commands = [
                [python, path, *arguments],
                [args.before.resolve(), "--as", "python3", path, *arguments],
                [args.after.resolve(), "--as", "python3", path, *arguments],
            ]
            verified = []
            for command in commands:
                if artifact:
                    artifact.unlink(missing_ok=True)
                run = subprocess.run(command, capture_output=True, check=True, env=env)
                digest = hashlib.sha256(artifact.read_bytes()).hexdigest() if artifact else None
                verified.append((run.stdout, run.stderr, digest))
            if not all(item == verified[0] for item in verified):
                raise RuntimeError(f"{name}: Python implementations disagree: {verified!r}")
            jobs[name] = commands
        if not jobs:
            raise SystemExit("no matching workloads")

        results = {name: [] for name in jobs}
        with args.output.open("w", newline="") as output:
            writer = csv.writer(output)
            writer.writerow(["trial", "workload", "cpython_ns", "prior_ns", "current_ns"])
            for trial in range(-2, args.samples):
                for name in rng.sample(list(jobs), len(jobs)):
                    times = [0, 0, 0]
                    for index in rng.sample(range(3), 3):
                        start = time.perf_counter_ns()
                        subprocess.run(jobs[name][index], capture_output=True, check=True, env=env)
                        times[index] = time.perf_counter_ns() - start
                    if trial >= 0:
                        results[name].append(times)
                        writer.writerow([trial, name, *times])
        for name, values in results.items():
            a, b, c = (statistics.median(column) / 1e6 for column in zip(*values))
            paired = statistics.median(after / before for _, before, after in values)
            print(f"{name:24}  {a:8.3f}  {b:8.3f}  {c:8.3f} ms   paired {paired:.3f}")


if __name__ == "__main__":
    main()

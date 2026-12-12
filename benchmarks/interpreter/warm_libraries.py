"""Measure repeated Linux library calls in an isolated home. Requires CPython and Matplotlib.

Run python3 warm_libraries.py PATH_TO_PR_YTHON. The warm worker must actually
serve each timed request. Cold imports and worker startup are excluded.
"""

import csv
import random
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

if (
    len(sys.argv) != 2
    or sys.implementation.name != "cpython"
    or not sys.platform.startswith("linux")
):
    sys.exit(__doc__)
pry = Path(sys.argv[1]).resolve()
cpy = Path(sys.executable)
scripts = {
    "matplotlib": """import matplotlib
matplotlib.use('Agg')
from matplotlib import pyplot as plt
import io, hashlib
fig, ax = plt.subplots(figsize=(3, 2), dpi=80)
ax.plot([1, 3, 2])
buf = io.BytesIO()
fig.savefig(buf, format='png')
print(hashlib.sha256(buf.getvalue()).hexdigest())
""",
    "sqlite3": """import sqlite3
conn = sqlite3.connect(':memory:')
conn.execute('CREATE TABLE items (a INT)')
conn.executemany('INSERT INTO items VALUES (?)', [(i,) for i in range(100)])
print(conn.execute('SELECT sum(a) FROM items').fetchone())
conn.close()
""",
}
rng = random.Random(42)
with tempfile.TemporaryDirectory() as work:
    d = Path(work)
    (d / "run").mkdir(mode=0o700)
    env = {
        "PATH": f"{cpy.parent}:/usr/bin:/bin",
        "HOME": work,
        "XDG_RUNTIME_DIR": str(d / "run"),
        "PR_YTHON_EXPLAIN": "1",
    }

    def run(*args):
        return subprocess.run(
            args,
            cwd=d,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            check=True,
            start_new_session=True,
            timeout=20,
        )

    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["workload", "round", "engine", "wall_ns"])
    run(pry, "--warm", "on")
    try:
        for name, code in scripts.items():
            ref = run(cpy, "-c", code)
            args = [pry, "--as", "python3", "-c", code]
            for i in range(10):
                test = run(*args)
                if b"running in a warm copy of CPython" in test.stderr:
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError(test.stderr)
            print(name, ref.stdout, file=sys.stderr)
            samples = {"cpython": [], "warm": []}
            for i in range(11):
                order = list(samples)
                rng.shuffle(order)
                for engine in order:
                    cmd = [cpy, "-c", code] if engine == "cpython" else args
                    t = time.perf_counter_ns()
                    r = run(*cmd)
                    dt = time.perf_counter_ns() - t
                    if r.stdout != ref.stdout or (
                        engine == "warm"
                        and b"running in a warm copy of CPython" not in r.stderr
                    ):
                        raise RuntimeError(
                            f"{name} {engine} returned {r.stdout!r} and {r.stderr!r}"
                        )
                    out.writerow([name, i, engine, dt])
                    samples[engine].append(dt)
            print(
                {k: round(statistics.median(v) / 1e6, 3) for k, v in samples.items()},
                file=sys.stderr,
            )
    finally:
        run(pry, "--warm", "off")

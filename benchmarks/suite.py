"""Compare pr-ython with CPython on many kinds of scripts, and show where it gains least.

    python3 benchmarks/suite.py PR_YTHON [--only PATTERN] [--rounds 7] [--save FILE] [--against FILE]

The scripts are in benchmarks/suite, a file for each area. Every one has to print the same as in
CPython. "work" is how many times faster a script is without what starting an empty one takes. A
script that pr-ython gives to CPython has the reason after it. Requires CPython, NumPy and Pillow.
"""

import argparse
import csv
import http.server
import json
import math
import os
import random
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from PIL import Image

SCRIPTS = Path(__file__).with_suffix("")
FIELDS = ["area", "script", "cpython_ms", "pr_ython_ms", "whole", "work", "cpython_mb", "pr_ython_mb", "handed_over"]


class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = json.dumps([{"id": i, "name": f"name {i}"} for i in range(500)]).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def scripts():
    """The name of each script, and its area and source."""
    found = {}
    for path in sorted(SCRIPTS.glob("*.py")):
        for part in path.read_text().split("# %% ")[1:]:
            name, source = part.split("\n", 1)
            found[f"{path.stem}/{name.strip()}"] = source
    return found


def make_inputs(work):
    """The files that the scripts read, always the same."""
    rng = random.Random(5)
    levels = ["INFO", "INFO", "INFO", "DEBUG", "WARN", "ERROR"]
    with open(work / "log.txt", "w") as log:
        for i in range(60_000):
            log.write(
                f"2026-01-{i % 28 + 1:02} {rng.choice(levels)} user=u{rng.randrange(500)} ms={rng.randrange(2000)}\n"
            )
    rows = [
        {"id": i, "kind": f"k{i % 9}", "ms": rng.randrange(900), "price": rng.random() * 100, "text": "some “text” é"}
        for i in range(25_000)
    ]
    (work / "data.json").write_text(json.dumps({"rows": rows}))
    (work / "data.jsonl").write_text("\n".join(map(json.dumps, rows)))
    with open(work / "data.csv", "w", newline="") as file:
        writer = csv.DictWriter(file, rows[0])
        writer.writeheader()
        writer.writerows(rows)
    for i in range(1_000):
        directory = work / "tree" / f"d{i % 25}" / f"e{i % 5}"
        directory.mkdir(parents=True, exist_ok=True)
        (directory / f"f{i}.{['py', 'txt'][i % 2]}").write_text("import os\nvalue = 1\n" * (i % 40 + 1))
    noise = Image.effect_noise((800, 450), 40)
    photo = Image.merge("RGB", [noise.resize((2400, 1350), box=(at, 0, at + 700, 400)) for at in (0, 40, 100)])
    photo.save(work / "photo.jpg", quality=90)
    photo.resize((960, 600)).quantize(64).convert("RGBA").save(work / "screen.png")


def run(command, work, env):
    """The wall time of a run in ms, and its exit code, output and errors."""
    start = time.perf_counter()
    done = subprocess.run(command, cwd=work, env=env, stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    return (time.perf_counter() - start) * 1000, (done.returncode, done.stdout, done.stderr)


def peak(command, work, env):
    """The most memory of a run in MB. A process of this one's own would seem to have as much as this."""
    done = run([str(work / "measure"), *command], work, env)[1]
    return json.loads(done[2])["rss_kb"] / 1024


def measure(name, source, options, work, url):
    """The row of a script, whose "work" is not known yet."""
    path = work / "script.py"
    path.write_text(source)
    env = os.environ | {"PATH": f"{Path(sys.executable).parent}{os.pathsep}{os.environ['PATH']}"}
    commands = {
        "cpython": [sys.executable, str(path), url],
        "pr_ython": [options.pr_ython, "--as", "python3", str(path), url],
    }
    explained = run(commands["pr_ython"], work, env | {"PR_YTHON_EXPLAIN": "1"})[1][2]
    reason = re.search(rb"declined: (.*)", explained)
    expected = run(commands["cpython"], work, env)[1]
    if expected[0] != 0:
        sys.exit(f"{name} fails in CPython: {expected[2].decode()}")
    times = {engine: [] for engine in commands}
    for number in range(options.rounds):
        for engine in list(commands)[:: 1 if number % 2 else -1]:
            elapsed, result = run(commands[engine], work, env)
            if result != expected:
                print(f"WRONG {name}: {engine} gave {result}, and not {expected}", file=sys.stderr)
                return None
            times[engine].append(elapsed)
    area, script = name.split("/")
    fastest = {engine: min(values) for engine, values in times.items()}
    return {
        "area": area,
        "script": script,
        "cpython_ms": fastest["cpython"],
        "pr_ython_ms": fastest["pr_ython"],
        "whole": fastest["cpython"] / fastest["pr_ython"],
        "cpython_mb": peak(commands["cpython"], work, env),
        "pr_ython_mb": peak(commands["pr_ython"], work, env),
        "handed_over": reason[1].decode() if reason else "",
    }


def mean(values):
    return math.exp(statistics.fmean(map(math.log, values))) if values else math.nan


def report(rows, before):
    print(f"{'script':38}{'CPython':>9}{'pr-ython':>9}{'whole':>8}{'work':>8}{'memory':>8}", end="")
    print(f"{'before':>9}" if before else "")
    for row in sorted(rows, key=lambda row: (not row["handed_over"], row["work"])):
        old = before.get((row["area"], row["script"]))
        print(
            f"{row['area'] + '/' + row['script']:38}"
            f"{row['cpython_ms']:9.1f}{row['pr_ython_ms']:9.1f}{row['whole']:7.1f}x{row['work']:7.1f}x"
            f"{row['pr_ython_mb'] / row['cpython_mb']:8.0%}"
            f"{f'{float(old["pr_ython_ms"]):9.1f}' if old else ''}  {row['handed_over']}"
        )
    print(f"\n{'mean of':18}{'scripts':>8}{'native':>8}{'whole':>8}{'work':>8}")
    for area in [*dict.fromkeys(row["area"] for row in rows), "all"]:
        own = [row for row in rows if area in (row["area"], "all")]
        native = [row for row in own if not row["handed_over"]]
        print(
            f"{area:18}{len(own):8}{len(native):8}{mean([row['whole'] for row in own]):7.1f}x"
            f"{mean([row['work'] for row in own]):7.1f}x"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("pr_ython", type=lambda path: str(Path(path).resolve(strict=True)))
    parser.add_argument("--only", default="", help="a regular expression for AREA/SCRIPT")
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--save", type=Path, help="write the results here as CSV")
    parser.add_argument("--against", type=Path, help="show the times of results saved before")
    options = parser.parse_args()
    if sys.implementation.name != "cpython" or not sys.platform.startswith("linux"):
        sys.exit(__doc__)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{server.server_port}/"
    chosen = {name: source for name, source in scripts().items() if re.search(options.only, name)}
    with tempfile.TemporaryDirectory() as directory:
        work = Path(directory)
        make_inputs(work)
        subprocess.run(["cc", "-O2", "-o", work / "measure", SCRIPTS.parent.parent / "tools/measure.c"], check=True)
        # All others have this subtracted, so it is measured more often.
        rounds, options.rounds = options.rounds, options.rounds * 5
        empty = measure("startup/empty", "pass\n", options, work, url)
        options.rounds = rounds
        rows = []
        for name, source in chosen.items():
            row = measure(name, source, options, work, url)
            if not row:
                continue
            # Less than a tenth of a millisecond cannot be told from none.
            started = {} if row["area"] == "startup" else empty
            own = {key: max(row[key] - started.get(key, 0), 0.1) for key in ("cpython_ms", "pr_ython_ms")}
            rows.append(row | {"work": own["cpython_ms"] / own["pr_ython_ms"]})
    before = {}
    if options.against:
        before = {(row["area"], row["script"]): row for row in csv.DictReader(options.against.open())}
    report(rows, before)
    if options.save:
        with options.save.open("w", newline="") as file:
            writer = csv.DictWriter(file, FIELDS, lineterminator="\n")
            writer.writeheader()
            for row in rows:
                writer.writerow(
                    {key: round(value, 3) if isinstance(value, float) else value for key, value in row.items()}
                )


main()

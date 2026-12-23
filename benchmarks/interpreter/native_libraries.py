"""Time scripts that use sqlite3, Pillow and urllib.request. Requires CPython and Pillow.

Run python3 native_libraries.py PATH_TO_PR_YTHON. Each script has to run without CPython and print
the same. The images and the database are made first, and requests go to a server in this process.
"""

import csv
import http.server
import json
import os
import random
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

from PIL import Image

if len(sys.argv) != 2 or sys.implementation.name != "cpython":
    sys.exit(__doc__)
pry = Path(sys.argv[1]).resolve()
os.environ["PR_YTHON_CPYTHON"] = sys.executable
BODY = json.dumps([{"id": i, "name": f"name {i}"} for i in range(2000)]).encode()


class Server(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Length", str(len(BODY)))
        self.end_headers()
        self.wfile.write(BODY)

    def log_message(self, *_):
        pass


scripts = {
    "sqlite3_small": """import sqlite3
conn = sqlite3.connect(':memory:')
conn.execute('CREATE TABLE items (a INT)')
conn.executemany('INSERT INTO items VALUES (?)', [(i,) for i in range(100)])
print(conn.execute('SELECT sum(a) FROM items').fetchone())
""",
    "sqlite3_group": """import sqlite3
conn = sqlite3.connect('log.db')
for row in conn.execute('SELECT kind, count(*), sum(size) FROM log GROUP BY kind ORDER BY kind'):
    print(*row)
""",
    "sqlite3_insert": """import sqlite3
conn = sqlite3.connect(':memory:')
conn.execute('CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, size REAL)')
conn.executemany('INSERT INTO t (name, size) VALUES (?, ?)', ((f'name {i}', i * 0.5) for i in range(100000)))
print(sum(size for (size,) in conn.execute('SELECT size FROM t')))
""",
    "png_size": """from PIL import Image
print(Image.open('screen.png').size)
""",
    "png_edit": """from PIL import Image
im = Image.open('screen.png').convert('RGB')
im.crop((100, 100, 900, 700)).resize((400, 300)).save('out.png')
""",
    "jpeg_thumbnail": """from PIL import Image
im = Image.open('photo.jpg')
im.thumbnail((400, 400))
im.save('out.jpg')
print(im.size)
""",
    "jpeg_save": """from PIL import Image
Image.open('photo.jpg').save('out.jpg', quality=90)
""",
    "urllib_json": """import json, sys, urllib.request
with urllib.request.urlopen(sys.argv[1], timeout=5) as response:
    print(response.status, len(json.load(response)))
""",
}


def make_inputs(work):
    """A photo of nine megapixels and a screenshot, both noisy enough to be work, and a log."""
    noise = Image.effect_noise((1000, 563), 40)
    bands = [noise.resize((4000, 2250), box=(at, 0, at + 900, 500)) for at in (0, 40, 100)]
    photo = Image.merge("RGB", bands)
    photo.save(work / "photo.jpg", quality=90)
    photo.resize((1440, 900)).quantize(64).convert("RGBA").save(work / "screen.png")
    with sqlite3.connect(work / "log.db") as conn:
        conn.execute("CREATE TABLE log (kind TEXT, size INT)")
        rows = ((f"kind {i % 7}", i * 31 % 1000) for i in range(50000))
        conn.executemany("INSERT INTO log VALUES (?, ?)", rows)


rng = random.Random(42)
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Server)
threading.Thread(target=server.serve_forever, daemon=True).start()
with tempfile.TemporaryDirectory() as work:
    make_inputs(Path(work))

    def run(command):
        for name in ("out.png", "out.jpg"):
            Path(work, name).unlink(missing_ok=True)
        start = time.perf_counter_ns()
        done = subprocess.run(command, cwd=work, capture_output=True, timeout=60, check=True)
        elapsed = time.perf_counter_ns() - start
        files = [path.read_bytes() for path in Path(work).glob("out.*")]
        return elapsed, (done.stdout, files)

    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(["workload", "round", "engine", "wall_ns"])
    for name, code in scripts.items():
        arguments = ["-c", code, f"http://127.0.0.1:{server.server_port}/"]
        commands = {
            "cpython": [sys.executable, *arguments],
            "native": [pry, "--as", "python3", "--native", *arguments],
        }
        expected = run(commands["cpython"])[1]
        samples = {engine: [] for engine in commands}
        for i in range(31):
            for engine in rng.sample(list(commands), len(commands)):
                elapsed, result = run(commands[engine])
                if result != expected:
                    raise RuntimeError(f"{name}: {engine} made something else")
                out.writerow([name, i, engine, elapsed])
                samples[engine].append(elapsed)
        medians = {engine: round(statistics.median(times) / 1e6, 2) for engine, times in samples.items()}
        print(name, medians, file=sys.stderr)

# %% sqlite_insert_select
import sqlite3
conn = sqlite3.connect(":memory:")
conn.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, size REAL)")
conn.executemany("INSERT INTO t (name, size) VALUES (?, ?)", ((f"n{i}", i * 0.5) for i in range(60_000)))
print(sum(size for (size,) in conn.execute("SELECT size FROM t WHERE name LIKE 'n1%'")))
# %% sqlite_many_queries
import sqlite3
conn = sqlite3.connect(":memory:")
conn.row_factory = sqlite3.Row
conn.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT)")
for i in range(5_000):
    conn.execute("INSERT INTO t VALUES (?, ?)", (i, f"n{i}"))
print(sum(len(conn.execute("SELECT * FROM t WHERE id = ?", (i,)).fetchone()["name"]) for i in range(5_000)))
# %% pillow_png
from PIL import Image
im = Image.open("screen.png").convert("RGB")
im.crop((50, 50, 700, 500)).resize((320, 240)).save("out.png")
print(im.size)
# %% pillow_jpeg
from PIL import Image
im = Image.open("photo.jpg")
im.thumbnail((300, 300))
im.save("out.jpg")
print(im.size)
# %% pillow_pixels
from PIL import Image
im = Image.open("screen.png").convert("RGB")
width, height = im.size
print(sum(im.getpixel((x, y))[0] for y in range(0, height, 4) for x in range(0, width, 4)))
# %% pillow_draw
from PIL import Image, ImageDraw
im = Image.new("RGB", (640, 480), "white")
draw = ImageDraw.Draw(im)
for i in range(200):
    draw.rectangle((i, i, i + 100, i + 50), outline="black", fill=(i, 0, 0))
    draw.line((0, i, 640, 480 - i), fill="blue")
print(im.getpixel((120, 120)))
# %% numpy_arrays
import numpy as np
a = np.arange(1_000_000, dtype=float).reshape(1000, 1000)
print(a.mean(), (a * 2 + 1).sum(), np.linalg.norm(a[0]))
# %% numpy_small
import numpy as np
print(np.array([1, 2, 3]).mean())
# %% urllib_request
import json, sys, urllib.request
with urllib.request.urlopen(sys.argv[1], timeout=5) as response:
    print(response.status, len(json.load(response)))
# %% urllib_many
import sys, urllib.request
print(sum(len(urllib.request.urlopen(sys.argv[1], timeout=5).read()) for _ in range(20)))

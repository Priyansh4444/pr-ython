# TemporaryDirectory, mkdtemp and gettempdir: names, modes and when directories go away.
import os
import re
import shutil
import tempfile
from pathlib import Path

base = tempfile.gettempdir()
print(os.path.isabs(base), os.path.isdir(base), base == tempfile.gettempdir())

with tempfile.TemporaryDirectory(prefix="fx_", suffix=".d") as d:
    name = os.path.basename(d)
    print(type(d).__name__, os.path.dirname(d) == base, bool(re.fullmatch(r"fx_[a-z0-9_]{8}\.d", name)))
    print(oct(os.stat(d).st_mode & 0o777), os.listdir(d))
    (Path(d) / "sub" / "deep").mkdir(parents=True)
    (Path(d) / "sub" / "deep" / "f.txt").write_text("hello")
    print(sorted(os.listdir(d)), (Path(d) / "sub/deep/f.txt").read_text())
print(os.path.exists(d))

outer = tempfile.mkdtemp(prefix="outer-")
with tempfile.TemporaryDirectory(dir=outer) as inner:
    print(os.path.dirname(inner) == outer, bool(re.fullmatch(r"tmp[a-z0-9_]{8}", os.path.basename(inner))))
print(os.listdir(outer), oct(os.stat(outer).st_mode & 0o777))

t = tempfile.TemporaryDirectory(dir=outer)
print(repr(t) == f"<TemporaryDirectory {t.name!r}>", os.path.isdir(t.name))
t.cleanup()
print(os.path.exists(t.name))
t.cleanup()

gone = tempfile.TemporaryDirectory(dir=outer).name
print(os.path.exists(gone))

kept = tempfile.TemporaryDirectory(dir=outer, delete=False)
with kept as k:
    pass
print(os.path.isdir(k))
kept.cleanup()
print(os.path.exists(k))

try:
    with tempfile.TemporaryDirectory(dir=outer) as failing:
        Path(failing, "x").write_text("x")
        raise ValueError("inside")
except ValueError as error:
    print("caught", error, os.path.exists(failing))

with tempfile.TemporaryDirectory(dir=outer) as removed:
    shutil.rmtree(removed)
print("removed inside ok", os.listdir(outer))

names = {os.path.basename(tempfile.mkdtemp(dir=outer)) for _ in range(50)}
print(len(names), all(re.fullmatch(r"tmp[a-z0-9_]{8}", n) for n in names))
shutil.rmtree(outer)
print(os.path.exists(outer))

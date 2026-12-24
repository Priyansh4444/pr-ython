"""What shutil, os and pathlib copy, move, create and remove; run in the tree that tests/suite/differential.rs builds."""
import os, shutil
from pathlib import Path
def info(p, like=None):
    if os.path.islink(p): return ("link", open(p).read())
    st = os.stat(p)
    same = like is not None and st.st_mtime == os.stat(like).st_mtime
    body = open(p).read() if os.path.isfile(p) else sorted(os.listdir(p))
    return (oct(st.st_mode), "mtime=src" if same else "mtime-new", body)
print("copyfile", shutil.copyfile("src.txt", "a.txt"), info("a.txt", "src.txt"))
print("copy", shutil.copy("src.txt", "b.txt"), info("b.txt", "src.txt"))
print("copy2", shutil.copy2("src.txt", "c.txt"), info("c.txt", "src.txt"), os.stat("c.txt").st_mtime)
print("copy into dir", shutil.copy(Path("src.txt"), Path("srcdir")), shutil.copy2("src.txt", "srcdir/"))
print("copyfile Path ret", repr(shutil.copyfile(Path("src.txt"), Path("d.txt"))))
print("copytree", shutil.copytree("srcdir", "t1"))
for root, dirs, files in sorted(os.walk("t1")):
    for n in sorted(dirs + files):
        p = os.path.join(root, n); print("  ", p, info(p, "srcdir" + p[2:]))
print("copytree symlinks", shutil.copytree("srcdir", "t2", symlinks=True), info("t2/link"))
print("copytree exist_ok", shutil.copytree("srcdir", "t2", dirs_exist_ok=True))
print("move file", shutil.move("a.txt", "srcdir"), shutil.move("b.txt", "b2.txt"), repr(shutil.move(Path("c.txt"), Path("c2.txt"))))
print("move dir", shutil.move("t1", "t3"), sorted(os.listdir("t3")))
print("makedirs", os.makedirs("m/a/b"), os.makedirs("m/a/b", exist_ok=True), Path("p/q/r").mkdir(parents=True), Path("p/q").mkdir(parents=True, exist_ok=True))
print("rmtree", shutil.rmtree("t3"), shutil.rmtree(Path("t2")), os.path.exists("t3"), os.path.exists("t2"))

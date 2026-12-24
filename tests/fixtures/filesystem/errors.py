"""Filesystem error messages and exception attributes; run in the tree that tests/suite/differential.rs builds."""
import os, shutil
from pathlib import Path
cases = [
    ("os.makedirs str", lambda: os.makedirs("ro/a/b/c")),
    ("os.makedirs Path", lambda: os.makedirs(Path("ro/a/b"))),
    ("Path.mkdir parents", lambda: Path("ro/a/b").mkdir(parents=True)),
    ("Path.mkdir", lambda: Path("ro/a").mkdir()),
    ("os.mkdir Path", lambda: os.mkdir(Path("ro/a"))),
    ("shutil.copy", lambda: shutil.copy("src.txt", "ro/dst.txt")),
    ("shutil.copy Path", lambda: shutil.copy(Path("src.txt"), Path("ro/dst.txt"))),
    ("shutil.copy2 into dir", lambda: shutil.copy2("src.txt", "ro")),
    ("shutil.copyfile", lambda: shutil.copyfile("src.txt", "ro/d.txt")),
    ("shutil.copy missing src", lambda: shutil.copy("nope.txt", "out.txt")),
    ("shutil.copytree", lambda: shutil.copytree("srcdir", "ro/t")),
    ("shutil.copytree Path", lambda: shutil.copytree(Path("srcdir"), Path("ro/t"))),
    ("Path.read_text", lambda: Path("nope").read_text()),
    ("Path.write_text", lambda: Path("ro/x").write_text("a")),
    ("open Path", lambda: open(Path("nope"))),
    ("Path.iterdir", lambda: list(Path("nope").iterdir())),
    ("os.listdir Path", lambda: os.listdir(Path("nope"))),
    ("Path.unlink", lambda: Path("nope").unlink()),
    ("Path.stat", lambda: Path("nope").stat()),
    ("os.remove Path", lambda: os.remove(Path("nope"))),
    ("Path.rmdir", lambda: Path("nope").rmdir()),
    ("shutil.rmtree", lambda: shutil.rmtree("nope")),
    ("shutil.rmtree Path", lambda: shutil.rmtree(Path("nope"))),
    ("os.rename", lambda: os.rename("nope", "x")),
    ("Path.rename", lambda: Path("nope").rename("x")),
    ("shutil.move into ro", lambda: shutil.move("src.txt", "ro/")),
    ("Path.touch", lambda: Path("ro/t").touch()),
    ("Path.read_bytes", lambda: Path("nope").read_bytes()),
    ("Path.open", lambda: Path("nope").open()),
]
for name, fn in cases:
    try:
        fn(); print(f"{name}: ok")
    except Exception as e:
        print(f"{name}: {type(e).__name__}: {e} | filename={getattr(e, 'filename', None)!r} filename2={getattr(e, 'filename2', None)!r}")
cases2 = [
    ("same file copy", lambda: shutil.copy("src.txt", "src.txt")),
    ("same file copyfile Path", lambda: shutil.copyfile(Path("src.txt"), "./src.txt")),
    ("rmtree Path, file inside ro-ish", lambda: shutil.rmtree(Path("locked"))),
    ("rmtree str nested", lambda: shutil.rmtree("locked")),
    ("rmtree ignore", lambda: shutil.rmtree("locked", ignore_errors=True)),
    ("rmtree file", lambda: shutil.rmtree("src.txt")),
    ("copytree entry errors", lambda: shutil.copytree("mixed", "out_mixed")),
    ("move dir exists", lambda: shutil.move("srcdir", ".")),
    ("move into itself", lambda: (os.makedirs("mv1/inner", exist_ok=True), shutil.move("mv1", "mv1/inner"))),
]
for name, fn in cases2:
    try:
        r = fn(); print(f"{name}: ok {r!r}")
    except Exception as e:
        print(f"{name}: {type(e).__name__}: {e} | filename={getattr(e, 'filename', None)!r}")

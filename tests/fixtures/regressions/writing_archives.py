import hashlib
import io
import os
import random
import tempfile
import zipfile
from datetime import datetime, timedelta
from pathlib import Path


def attempt(work):
    try:
        print(repr(work()))
    except Exception as error:
        print(type(error).__name__, error)


def show(archive):
    with zipfile.ZipFile(archive) as z:
        for info in z.infolist():
            print(info.filename, info.file_size, info.compress_size, info.compress_type, info.CRC, oct(info.external_attr),
                  info.flag_bits, info.header_offset, info.create_system, abs(datetime(*info.date_time) - datetime.now()) < timedelta(seconds=5))
        print(z.testzip())


random.seed(4)
words = ["alpha", "beta", "gamma", "delta\n", "é", " ", "0", "=="]
large = "".join(random.choice(words) for _ in range(60_000))
with tempfile.TemporaryDirectory() as folder:
    os.chdir(folder)
    Path("notes.txt").write_text("notes\n" * 100)
    Path("large.txt").write_text(large)
    Path("noise.bin").write_bytes(random.randbytes(100_000))
    Path("sub/deep").mkdir(parents=True)
    Path("sub/deep/tool.sh").write_text("#!/bin/sh\n")
    os.chmod("notes.txt", 0o644)
    os.chmod("large.txt", 0o600)
    os.chmod("noise.bin", 0o640)
    os.chmod("sub", 0o755)
    os.chmod("sub/deep/tool.sh", 0o755)
    for path in ["notes.txt", "large.txt", "noise.bin", "sub/deep/tool.sh", "sub"]:
        os.utime(path, (1_700_000_001, 1_700_000_001))

    # Files, whose times are known, so that every byte is the same.
    for method, level in [(zipfile.ZIP_STORED, None), (zipfile.ZIP_DEFLATED, None), (zipfile.ZIP_DEFLATED, 9), (8, 1)]:
        with zipfile.ZipFile("files.zip", "w", method, compresslevel=level) as z:
            for path in ["notes.txt", "large.txt", "noise.bin", "sub/deep/tool.sh", "sub"]:
                z.write(path)
            z.write(Path("notes.txt"), "/renamed/../other/é.txt")
            z.write("notes.txt", arcname="stored.txt", compress_type=zipfile.ZIP_STORED)
            print(z.namelist(), z.filename, z.mode)
        data = Path("files.zip").read_bytes()
        print(len(data), hashlib.sha256(data).hexdigest())
        with zipfile.ZipFile("files.zip") as z:
            print(z.read("large.txt").decode() == large, z.testzip(), z.getinfo("sub/").is_dir())

    # Entries from the program.
    with zipfile.ZipFile("made.zip", mode="w", compression=zipfile.ZIP_DEFLATED) as z:
        print(z.writestr("a/b.csv", "a,b\n1,2\n"), z.writestr("data.bin", bytes(1000)), z.writestr("empty", b""))
        z.writestr("naïve.json", '{"k": [1]}', compress_type=zipfile.ZIP_STORED)
        z.writestr("large", large, compresslevel=9)
    show("made.zip")
    memory = io.BytesIO()
    memory.write(b"before")
    with zipfile.ZipFile(memory, "w") as z:
        z.writestr("one", "1" * 100)
        z.writestr("two", "2" * 100, zipfile.ZIP_DEFLATED)
    print(len(memory.getvalue()), memory.getvalue()[:10], memory.tell())
    show(memory)
    with zipfile.ZipFile("empty.zip", "w"):
        pass
    print(Path("empty.zip").read_bytes())

    # What goes wrong.
    z = zipfile.ZipFile("new.zip", "x")
    z.writestr("one", "1")
    z.close()
    z.close()
    attempt(lambda: z.writestr("two", "2"))
    attempt(lambda: z.write("notes.txt"))
    attempt(lambda: zipfile.ZipFile("new.zip", "x"))
    attempt(lambda: zipfile.ZipFile("none/new.zip", "w"))
    with zipfile.ZipFile("partial.zip", "w") as z:
        attempt(lambda: z.write("missing.txt"))
        z.write("notes.txt")
    show("new.zip")
    with zipfile.ZipFile("partial.zip") as z:
        print(z.namelist())
    try:
        with zipfile.ZipFile("failed.zip", "w") as z:
            z.writestr("kept", "yes")
            raise KeyError("inside")
    except KeyError as error:
        print(repr(error), zipfile.ZipFile("failed.zip").namelist())

    # An archive that nobody closes.
    left = zipfile.ZipFile("left.zip", "w")
    left.writestr("kept", "yes")
    del left
    print(zipfile.ZipFile("left.zip").namelist())
    os.chdir("/")

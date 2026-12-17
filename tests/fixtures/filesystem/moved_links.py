# shutil.move of symlinks, within a file system and to another.
import os
import shutil
import tempfile

other = "/dev/shm" if os.path.isdir("/dev/shm") else None
with tempfile.TemporaryDirectory() as here, tempfile.TemporaryDirectory(dir=other) as there:
    for root in (here, there):
        link = os.path.join(here, "link")
        os.symlink("gone/nowhere", link)
        moved = shutil.move(link, os.path.join(root, "moved"))
        print(os.path.relpath(moved, root), os.readlink(moved), os.path.lexists(link))
        os.symlink("second", link)
        try:
            shutil.move(link, os.path.join(root, "missing", "moved"))
        except OSError as e:
            print(type(e).__name__, e.errno, e.strerror, os.path.lexists(link))
        os.unlink(link)
    path, hard = os.path.join(here, "file"), os.path.join(here, "hard")
    with open(path, "w") as f:
        f.write("text")
    os.link(path, hard)
    print(os.path.samefile(path, hard), open(hard).read())
    for call in (lambda: os.readlink(path), lambda: os.symlink("x", hard), lambda: os.link(path + "2", hard), lambda: os.link(path, hard)):
        try:
            call()
        except OSError as e:
            print(type(e).__name__, e.errno, e.strerror, [os.path.basename(str(n)) for n in (e.filename, e.filename2)])

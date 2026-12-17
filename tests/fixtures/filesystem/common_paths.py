# os.path.commonpath and samefile.
import os
import tempfile
from os import path as p

for paths in (["/usr/lib", "/usr/local/lib"], ("a/b/c", "a/b", "a/./b/d"), ["/a", "/b"], ["a", "b"], ["x//y/", "x/y"], iter(["/q/r", "/q/r/s"]), ["only/one/"], ["/"], [""]):
    print(repr(p.commonpath(paths)))
for paths in ([], ["/a", "b"]):
    try:
        print(p.commonpath(paths))
    except ValueError as e:
        print(type(e).__name__, e)
with tempfile.TemporaryDirectory() as folder:
    name = os.path.join(folder, "a")
    open(name, "w").close()
    os.symlink(name, name + "b")
    print(os.path.samefile(name, name + "b"), os.path.samefile(name, folder))
    try:
        os.path.samefile(name, name + "missing")
    except FileNotFoundError as e:
        print(e.errno, os.path.basename(e.filename))

"""`~` in paths: homes that end in slashes, that are the root or empty, and those of named users."""
import os
from pathlib import Path

PATHS = ["~", "~/", "~/a", "~//a/", "a/~", "/~", "", "~/~"]
for home in ["/home/someone", "/home/someone/", "/", "//", "", "relative/home", "/é"]:
    os.environ["HOME"] = home
    print(repr(home), [os.path.expanduser(path) for path in PATHS])
    print([str(Path(path).expanduser()) for path in PATHS], Path.home())
print([os.path.expanduser(path) for path in ["~root", "~root/", "~root/a/~", "x~root"]], Path("~root/a").expanduser())

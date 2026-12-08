# Directories and files created with an explicit mode, which the umask narrows.
import os
import tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as root:
    base = Path(root)
    (base / "private").mkdir(mode=0o700)
    (base / "deep/er/est").mkdir(0o750, parents=True)
    (base / "deep/er/est").mkdir(mode=0o700, parents=True, exist_ok=True)
    os.mkdir(base / "plain", 0o711)
    os.mkdir(str(base / "kw"), mode=0o755)
    os.makedirs(base / "made/inner", mode=0o701)
    os.makedirs(base / "made/inner", 0o700, True)
    (base / "tool.sh").touch(mode=0o755)
    (base / "data.txt").touch(0o600)
    (base / "data.txt").touch(mode=0o644)
    (base / "default").touch()
    for name in ["private", "deep", "deep/er", "deep/er/est", "plain", "kw", "made", "made/inner", "tool.sh", "data.txt", "default"]:
        print(name, oct(os.stat(base / name).st_mode & 0o777))
    try:
        (base / "data.txt").touch(exist_ok=False)
    except FileExistsError as error:
        print(type(error).__name__, error.errno)
    try:
        os.mkdir(base / "plain", 0o700)
    except FileExistsError as error:
        print(type(error).__name__, error.errno)

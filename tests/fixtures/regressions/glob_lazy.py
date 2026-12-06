# Path.glob and rglob under "**" walk lazily; results and their order must match CPython's
# generators, including when the loop stops early. Runs over this repository's tests/fixtures.
import os
from pathlib import Path

base = Path(__file__).resolve().parent.parent
os.chdir(base)
patterns = ["**/*.py", "**", "**/", "**/regressions/*.py", "**/*fuzz*", "*/*.py", "**/**/*.py",
            "regressions/**/*.py", "**/*", "**/tracebacks", "**/nothing-here"]
for pattern in patterns:
    found = [str(p) for p in Path(".").glob(pattern)]
    print(pattern, len(found), found[:5], found[-3:])
    absolute = [str(p).replace(str(base), "BASE") for p in base.glob(pattern)]
    print(len(absolute), absolute[:3])
print([str(p) for p in Path(".").rglob("*.py")][:7], len(list(Path("regressions").rglob("*"))))
seen = 0
for p in Path(".").glob("**/*.py"):
    seen += 1
    if seen > 3:
        break
    print(p, p.parts, p.is_file(), p.suffix)
walker = base.rglob("*.py")
print(next(walker).name, next(walker).name)

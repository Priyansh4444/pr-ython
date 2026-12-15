import os
import re
import shutil
import tempfile
from pathlib import Path

root = Path(tempfile.mkdtemp())
for d in ("src", "src/core", "docs"):
    (root / d).mkdir(parents=True, exist_ok=True)
for i in range(24):
    folder = ("src", "src/core", "docs")[i % 3]
    body = "\n".join(
        f"def handler_{i}_{n}(request, limit={n}):  # TODO(user{n % 5}): item {n}\n    return request.get('k{n}') or {n * i}\n"
        for n in range(30)
    )
    (root / folder / f"file_{i}.{'py' if i % 3 else 'md'}").write_text(body, encoding="utf-8")

pattern = re.compile(r"def (\w+)\(([^)]*)\)")
todo = re.compile(r"TODO\((?P<who>\w+)\):\s*(.+)$", re.M)
seen = {}
for path in sorted(root.rglob("*.py")):
    source = path.read_text(encoding="utf-8")
    names = pattern.findall(source)
    owners = {m.group("who") for m in todo.finditer(source)}
    seen[path.relative_to(root).as_posix()] = (len(names), len(owners))
    for number, line in enumerate(source.split("\n"), 1):
        if "limit=7" in line:
            print(f"{path.name}:{number}: {line.strip()[:60]}")
for name, counts in seen.items():
    print(name, counts)
changed = re.sub(r"handler_(\d+)", lambda m: f"h{int(m.group(1)) + 1}", source)
print(len(changed), re.split(r"[,;]\s*", "a, b;c")[1], os.path.basename(str(root / "x.txt")))
print(sum(len(files) for base, dirs, files in os.walk(root)))
shutil.rmtree(root)

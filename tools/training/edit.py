import sys
import tempfile
from pathlib import Path

target = Path(tempfile.gettempdir()) / "pr-ython-training-edit.txt"
target.write_text("alpha = 1\nbeta = 2\n\ndef run():\n    return alpha + beta\n" * 20)
source = target.read_text()
old = "    return alpha + beta\n"
new = "    total = alpha + beta\n    return total\n"
assert old in source, "marker not found"
source = source.replace(old, new, 1)
i = source.index("def run")
source = source[:i] + "# edited\n" + source[i:]
target.write_text(source)
lines = target.read_text().splitlines()
for n, line in enumerate(lines[:12], start=1):
    print(f"{n:4} {line}")
print(source.count("return"), target.stat().st_size, target.exists(), file=sys.stderr)
target.unlink()
print("done" if not target.exists() else "left")

"""Realistic glob, fnmatch, and regex edge cases matching common agent file-scanning workloads."""

import fnmatch
import re
import tempfile
from pathlib import Path

# 1. fnmatch / GlobPattern wildcard edge cases (including overlap, regex metachars, ? and []).
names = [
    "",
    "a",
    "aa",
    "aba",
    "abca",
    "a.py",
    "foo_test.py",
    "test_foo.py",
    "a+b(c).json",
    "src/sub/mod_v2.rs",
    "x1y2z",
    "x9y",
    "README.md",
]
patterns = [
    "*",
    "**",
    "*.py",
    "test_*",
    "test_*.py",
    "a*a",
    "a*b*a",
    "*_v2.*",
    "*.json",
    "a+b(c).json",
    "README.md",
    "x?y",
    "x[0-9]y[!a]z",
    "*sub*",
    "***",
    "missing",
]
for pat in patterns:
    hits = [n for n in names if fnmatch.fnmatchcase(n, pat)]
    filt = fnmatch.filter(names, pat)
    assert hits == filt, (pat, hits, filt)
    print(pat, hits)

# 2. Path.glob / rglob across a synthetic directory tree.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    for rel in [
        "app.py",
        "notes.md",
        "data.json",
        "pkg/__init__.py",
        "pkg/mod_a.py",
        "pkg/sub/mod_b.py",
        "pkg/sub/config.json",
        "pkg/sub/test_mod.py",
    ]:
        p = root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(f"# {rel}\n")
    print("glob *.py:", sorted(p.name for p in root.glob("*.py")))
    print("rglob *.py:", sorted(str(p.relative_to(root)) for p in root.rglob("*.py")))
    print("glob **/*.json:", sorted(str(p.relative_to(root)) for p in root.glob("**/*.json")))
    print("glob **/test_*.py:", sorted(str(p.relative_to(root)) for p in root.glob("**/test_*.py")))
    print("glob **/*_*.*:", sorted(str(p.relative_to(root)) for p in root.glob("**/*_*.*")))

# 3. re.findall (0, 1, 2 groups, empty matches, escaped literal without char class, Unicode).
sample = "alpha=10 beta=20 file.py other.py café=30\nline2 γ=40\n"
print("findall lit:", re.findall(r"\.py", sample))
print("findall 0g:", re.findall(r"[a-z]+=[0-9]+", sample))
print("findall 1g:", re.findall(r"([a-z]+)=[0-9]+", sample))
print("findall 2g:", re.findall(r"([a-z]+)=([0-9]+)", sample))
print("findall empty:", re.findall(r"a*", "aba"))
print("findall uni:", re.findall(r"\w+", sample))
print("findall ci:", re.findall(r"alpha|beta", sample, re.IGNORECASE))

# 4. re.sub / re.subn (no match, count=0/1/-1, backrefs, empty matches, callable).
print("sub nomatch:", re.sub(r"zzz", "X", sample))
print("subn nomatch:", re.subn(r"zzz", "X", sample))
print("sub count0:", re.sub(r"[0-9]+", "N", sample, count=0))
print("sub count1:", re.sub(r"[0-9]+", "N", sample, count=1))
print("sub count-1:", re.sub(r"[0-9]+", "N", sample, count=-1))
print("subn backref:", re.subn(r"([a-z]+)=([0-9]+)", r"\1:\2", sample))
print("sub empty:", re.sub(r"a*", "-", "ba"))
print("sub fn:", re.sub(r"[0-9]+", lambda m: str(int(m.group(0)) + 1), "a=1 b=2"))

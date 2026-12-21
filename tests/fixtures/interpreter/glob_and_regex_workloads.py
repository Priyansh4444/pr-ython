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

# 5. SimpleAscii greedy/backtracking/UTF-8 edge cases (escaped literals, negated classes, bounds).
mixed = "a,b;c,d;é,f;x,y,z;aaab;12345,67890,end;"
for pat in [
    r"[^,;]*,[^,;]*;",
    r"[^,;]*\,[^,;]*\;",
    r"[^,;]{1,5},",
    r"[^,;]{2,4},",
    r"[^,]{1,3},",
    r"[^ab]*,[^ab]*;",
    r"a*ab",
    r"a+a",
    r"[^x]*x[^x]*y",
    r"[^x]*y",
    r"[^a]*",
    r"[a-z]+=[0-9]+",
    r"\d{2,4}",
]:
    print("edge", pat, re.findall(pat, mixed))
    print("edge_sub", pat, re.sub(pat, "#", mixed))
    print("edge_iter", pat, [m.span() for m in re.finditer(pat, mixed)])

# Non-ASCII UTF-8 negated class with finite bound vs unbounded.
uni = "αβγ,δ;εζ,η;θι,κ;"
print("uni unbounded:", re.findall(r"[^,;]*,[^,;]*;", uni))
print("uni bounded:", re.findall(r"[^,;]{1,2},", uni))
print("uni empty retry:", re.findall(r"a*", "éaé"))

# 6. JSON SWAR string scan, escaped strings, control-char errors, and >16-column row hints.
import json

rows = [
    {f"col_{c}": (f"v{r}_{c}\n\"\\\t\u00e9" if c % 3 == 0 else f"plain_{r}_{c}") for c in range(24)}
    for r in range(5)
]
encoded = json.dumps(rows)
decoded = json.loads(encoded)
assert decoded == rows
print("json rows:", len(decoded), len(decoded[0]), decoded[0]["col_0"], decoded[4]["col_23"])

for bad in ['"bad\x01str"', '"bad\nstr"', '"bad\x1fstr"', '"unterminated', '"bad\\q"']:
    try:
        json.loads(bad)
        print("json bad UNEXPECTED OK", repr(bad))
    except json.JSONDecodeError as exc:
        print("json bad:", exc.msg, exc.pos, exc.lineno, exc.colno)

# 7. AltSpan capturing alternation edge cases + JSONL KeyCache uniqueness across >128 keys.
alt_pat = re.compile(r'([^"\n;]{1,20}):([^";]*(?:alpha_one|beta_two|gamma_thr|delta_for)[^";]*);')
alt_text = (
    'foo:pre alpha_one post;'
    'bar:no match here;'
    'baz:beta_two and gamma_thr;'
    'éé:delta_for;'
    ':alpha_one;'
    '1234567890123456789012345:alpha_one;'
    'ok:alpha_one'
)
for m in alt_pat.finditer(alt_text):
    print("alt:", m.span(), m.groups())
print("alt findall:", alt_pat.findall(alt_text))

# Repeat JSONL-like lines with both duplicate keys and >128 unique keys.
many_lines = [
    json.dumps({"a": 1, "b": "plain", "c": "esc\n\"\\x", "d": [1, -42, 0, 999999999999999999]}),
    '{"a": 1, "a": 2, "b": 3}',
    json.dumps({f"k_{i}": i for i in range(150)}),
]
for line in many_lines:
    parsed = json.loads(line)
    print("jsonl:", len(parsed), parsed.get("a"), parsed.get("d"), parsed.get("k_149"))

# 8. json.loads subset fast path inside a for loop (valid, dup keys, missing keys, nested, error).
subset_lines = [
    json.dumps({"id": 1, "skip": {"nested": [1, 2, 3], "s": "a\"b\\c\n\u00e9"}, "ok": True}),
    '{"id": 2, "id": 9, "skip": [true, false, null, 1.5e-2], "ok": false}',
    '{"skip": 123}',
    '{"id": 3, "bad": [1, }',
]
subset_out = []
for raw in subset_lines:
    try:
        rec = json.loads(raw)
        subset_out.append((rec.get("id"), rec.get("ok", "MISSING")))
    except json.JSONDecodeError as err:
        subset_out.append(("ERR", err.msg, err.pos))
print("subset:", subset_out)

# 9. 4-branch AltSpan with 4 distinct first bytes.
alt4 = re.compile(r'([^":;]{1,20}):([^":;]*(?:alpha_one|beta_two|gamma_thr|delta_for)[^":;]*);')
print("alt4:", [m.groups() for m in alt4.finditer('a:x alpha_one;b:miss;c:gamma_thr y;d:delta_for;')])

#!/usr/bin/env python3
"""Targeted differential fuzzer for pr-ython's aggressive fast paths:
  1. JSONL subset / keep_other_keys / chained nested Dict->ListOfDicts / TypeOnly / mmap / escapes.
  2. Fused re.findall filter comprehensions + PivotMemmem + AltSpan + UTF-8.
  3. Monotonic GlobWalk skip_parts pruning + exact DFS order + shadowed `any`.

Usage: python3 tools/fuzz_fastpaths.py BINARY SEED COUNT
"""

import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

CPYTHON = os.environ.get("CPYTHON") or shutil.which("python3")


def rand_json_val(r, depth=0):
    if depth >= 3:
        return r.choice([None, True, False, r.randint(-999, 999), r.uniform(-50, 50), "s" * r.randint(0, 90), "a\"b\\c\n\u00e9"])
    kind = r.choice(["null", "bool", "int", "float", "str", "list", "dict"])
    if kind == "null":
        return None
    if kind == "bool":
        return r.choice([True, False])
    if kind == "int":
        return r.randint(-10000, 10000)
    if kind == "float":
        return r.choice([0.0, -0.0, 1.5e-3, 123.456, -9.25e4])
    if kind == "str":
        base = r.choice(["abc", "x" * 70, "pre\\\"mid\\\\\"end\\n" + "z" * 40, "éé\u00f1", "", "line1\nline2"])
        return base + r.choice(["", "1", "\\", '"', "q" * 65])
    if kind == "list":
        return [rand_json_val(r, depth + 1) for _ in range(r.randint(0, 4))]
    return {r.choice(["a", "b", "c", "skip", "k\"1"]): rand_json_val(r, depth + 1) for _ in range(r.randint(0, 4))}


def json_program(r, td):
    data_path = td / f"j_{r.randrange(1 << 30)}.jsonl"
    use_big = r.random() < 0.25
    nrows = r.randint(15, 60) if not use_big else 2200
    lines = []
    for i in range(nrows):
        if i % 17 == 0 and r.random() < 0.4:
            # Duplicate keys, surrogate pair, trailing spaces, or non-object fallback.
            lines.append(r.choice([
                '{"wrap": {"items": [{"kind": "a", "payload": "x", "payload": 7}]}}  ',
                '{"wrap": "not_dict", "drop": "' + "p" * 80 + '"}',
                '{"wrap": {"items": [1, {"kind": "b", "payload": [1, 2]}]}}',
                '{"kind": "s", "k\\"1": "' + "d" * 75 + '\\uD83D\\uDE00", "items": [{"kind": "c", "payload": null}]}',
                '[1, 2, 3]',
            ]))
            continue
        if use_big and i > 10:
            lines.append(lines[i % 10])
            continue
        items = []
        for _ in range(r.randint(0, 4)):
            item = {
                "kind": r.choice(["a", "b", "c", None]),
                "payload": rand_json_val(r, 1),
                "extra": rand_json_val(r, 1),
            }
            if r.random() < 0.2:
                del item["payload"]
            items.append(item)
        obj = {
            "wrap": {"items": items, "drop": rand_json_val(r, 1)},
            "items": items,
            "skip": rand_json_val(r, 0),
            "tag": r.choice(["x", "y", "z"]),
        }
        lines.append(json.dumps(obj))
    if r.random() < 0.2:
        lines.append('{"bad": [1, }')
    sep = "\r\n" if r.random() < 0.15 else "\n"
    data_path.write_bytes((sep.join(lines) + sep).encode("utf-8"))
    variant = r.choice(["chained_type", "direct_subset", "keep_keys", "type_shadow"])
    if variant == "chained_type":
        return f"""import json
from pathlib import Path
c, t, e = {{}}, {{}}, []
for line in Path({str(data_path)!r}).open(encoding="utf-8"):
    try:
        o = json.loads(line)
        if isinstance(o, dict):
            w = o.get("wrap", {{}})
            if isinstance(w, dict):
                for it in w.get("items", []):
                    if isinstance(it, dict):
                        k = it.get("kind")
                        c[k] = c.get(k, 0) + 1
                        tn = type(it.get("payload")).__name__
                        t[tn] = t.get(tn, 0) + 1
                    else:
                        e.append(("ND", type(it).__name__))
            else:
                e.append(("NW", type(w).__name__))
        else:
            e.append(("NO", type(o).__name__))
    except json.JSONDecodeError as err:
        e.append(("ERR", err.msg, err.pos))
print(sorted(c.items(), key=lambda kv: repr(kv[0])), sorted(t.items()), e)
"""
    if variant == "direct_subset":
        return f"""import json
from pathlib import Path
c, t = {{}}, {{}}
for line in Path({str(data_path)!r}).open(encoding="utf-8"):
    try:
        o = json.loads(line)
        if not isinstance(o, dict):
            continue
        for k in o:
            c[k] = c.get(k, 0) + 1
        for it in o.get("wrap", {{}}).get("items", []) if isinstance(o.get("wrap"), dict) else []:
            if isinstance(it, dict):
                tn = type(it.get("payload")).__name__
                t[tn] = t.get(tn, 0) + 1
    except json.JSONDecodeError:
        pass
print(sorted(c.items()), sorted(t.items()))
"""
    if variant == "keep_keys":
        return f"""import json
from pathlib import Path
ks, tags = {{}}, {{}}
for line in Path({str(data_path)!r}).open(encoding="utf-8"):
    try:
        o = json.loads(line)
        if isinstance(o, dict):
            for k in o:
                ks[k] = ks.get(k, 0) + 1
            tg = o.get("tag")
            tags[tg] = tags.get(tg, 0) + 1
    except json.JSONDecodeError:
        pass
print(sorted(ks.items()), sorted(tags.items(), key=lambda kv: repr(kv[0])))
"""
    return f"""import json
from pathlib import Path
type = lambda x: str
out = []
for line in Path({str(data_path)!r}).open(encoding="utf-8"):
    try:
        o = json.loads(line)
        w = o.get("wrap", {{}}) if isinstance(o, dict) else {{}}
        if isinstance(w, dict):
            for it in w.get("items", []):
                if isinstance(it, dict):
                    out.append(type(it.get("payload")).__name__)
    except json.JSONDecodeError:
        pass
print(len(out), out[:5])
"""


def regex_program(r):
    tokens = ["aa", "aaa", "foo", "bar", "baz", "qux", "TAG_HIT", "alpha_one", "beta_two", "é", "123", "xyz"]
    delim = r.choice([";", ":", "|"])
    parts = ["".join(r.choices(tokens, k=r.randint(1, 3))) for _ in range(r.randint(40, 140))]
    text = delim.join(parts) + delim
    if r.random() < 0.25:
        text = text * 30
    pat1 = r.choice([
        rf"[^{delim}]+",
        rf"[^{delim}]*TAG_HIT[^{delim}]*{delim}",
        r"[^a]*aa[a-z]",
        r"([a-z]{1,8}):([a-z_]*(?:alpha_one|beta_two|TAG_HIT)[a-z_]*)",
        r"foo|bar|baz",
    ])
    sub = r.choice([r"foo|baz", r"TAG", r"^[a-z]+", r"a+b", r"é"])
    lit1 = r.choice(["foo", "bar", "aa", "TAG", "é", "nope"])
    lit2 = r.choice(["baz", "qux", "123", "xyz"])
    fn = r.choice(["search", "match", "fullmatch"])
    neg = "not " if r.random() < 0.35 else ""
    in_op = r.choice(["in", "not in"])
    if "alpha_one" in pat1:
        return f"""import re
pat = re.compile({pat1!r})
text = {text.replace(delim, ':')!r}
print([m.groups() for m in pat.finditer(text)])
"""
    mode = r.choice(["mod", "comp", "empty_guard", "shadow_re"])
    if mode == "mod":
        return f"""import re
p1 = {pat1!r}
p2 = {sub!r}
t = {text!r}
print([m for m in re.findall(p1, t) if {neg}re.{fn}(p2, m) and ({lit1!r} {in_op} m or {lit2!r} in m)])
"""
    if mode == "comp":
        return f"""import re
c1 = re.compile({pat1!r})
c2 = re.compile({sub!r})
t = {text!r}
print([m for m in c1.findall(t) if {neg}c2.{fn}(m) and ({lit1!r} {in_op} m)])
"""
    if mode == "empty_guard":
        return f"""import re
t = {text!r}
print([m for m in re.findall(r"NEVER_MATCH_ZZZ", t) if re.search(r"[unclosed", m)])
"""
    return f"""import re
class Fake:
    def findall(self, p, t): return ["aa", "bb"]
    def search(self, p, t): return t == "aa"
re = Fake()
print([m for m in re.findall("x", "y") if re.search("z", m)])
"""


def glob_program(r, td):
    root = td / f"g_{r.randrange(1 << 30)}"
    names = ["keep", "skip_a", "skip_b", "nested", "other"]
    root.mkdir()
    for _ in range(r.randint(8, 22)):
        depth = r.randint(1, 3)
        sub = root.joinpath(*[r.choice(names) for _ in range(depth)])
        sub.mkdir(parents=True, exist_ok=True)
        fname = r.choice(["a.py", "b.py", "skip_a.py", "skip_b.py", "note.txt"])
        (sub / fname).write_text("ok", encoding="utf-8")
    skip_set = r.choice([('skip_a',), ('skip_a', 'skip_b'), ('missing',)])
    container = r.choice(["tuple", "list", "set"])
    if container == "tuple":
        skip_lit = repr(skip_set)
    elif container == "list":
        skip_lit = repr(list(skip_set))
    else:
        skip_lit = "{" + ", ".join(repr(x) for x in skip_set) + "}"
    start = root / "skip_a" if r.random() < 0.2 and (root / "skip_a").exists() else root
    shadow = r.random() < 0.2
    limit = r.randint(1, 20)
    if shadow:
        return f"""from pathlib import Path
any = lambda it: False
out = []
for p in Path({str(start)!r}).glob("**/*.py"):
    if any(s in p.parts for s in {skip_lit}):
        continue
    out.append(str(p.relative_to({str(start)!r})))
print(out)
"""
    return f"""from pathlib import Path
out = []
for p in Path({str(start)!r}).glob("**/*.py"):
    if any(s in p.parts for s in {skip_lit}):
        continue
    out.append(str(p.relative_to({str(start)!r})))
    if len(out) >= {limit}:
        break
print(out)
"""


def main():
    binary, seed, count = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    rng = random.Random(seed)
    counts = {"json": 0, "regex": 0, "glob": 0}
    with tempfile.TemporaryDirectory() as td_str:
        td = Path(td_str)
        for i in range(count):
            kind = ["json", "regex", "glob"][i % 3]
            counts[kind] += 1
            if kind == "json":
                code = json_program(rng, td)
            elif kind == "regex":
                code = regex_program(rng)
            else:
                code = glob_program(rng, td)
            script = td / f"prog_{i}.py"
            script.write_text(code, encoding="utf-8")
            cpy = subprocess.run([CPYTHON, str(script)], cwd=td, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            pr = subprocess.run([binary, str(script)], cwd=td, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            if (cpy.returncode, cpy.stdout, cpy.stderr) != (pr.returncode, pr.stdout, pr.stderr):
                print(f"MISMATCH #{i} ({kind})")
                print(f"  cpy rc={cpy.returncode} out={cpy.stdout[:200]!r} err={cpy.stderr[:200]!r}")
                print(f"  pr  rc={pr.returncode} out={pr.stdout[:200]!r} err={pr.stderr[:200]!r}")
                sys.exit(1)
    print(f"OK fuzz_fastpaths.py: {count}/{count} {counts}")


if __name__ == "__main__":
    main()

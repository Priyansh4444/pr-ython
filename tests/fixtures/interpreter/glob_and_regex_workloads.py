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

# 10. json.loads keep_other_keys fast path (for k in obj + obj.get + list fallback + syntax error).
key_lines = [
    json.dumps({"z": [1, 2], "a": {"deep": "x\"y\n\u00e9"}, "items": [{"n": 1}, {"n": 2}]}),
    '{"z": 1, "z": 2, "items": [{"n": 3}]}',
    '[1, 2, 3]',
    '{"z": 1, "bad": [1, }',
]
key_out = []
for raw in key_lines:
    try:
        doc = json.loads(raw)
        if isinstance(doc, dict):
            ks = [k for k in doc]
            vals = doc.get("items", [])
            key_out.append((ks, len(vals), "a" in doc))
        else:
            key_out.append(("LIST", doc))
    except json.JSONDecodeError as err:
        key_out.append(("ERR", err.msg, err.pos))
print("keep_keys:", key_out)

# 11. Zero-copy parallel JSONL loop (AVX2 skip_str, escapes, surrogates, dup/escaped keys, break, post-loop var).
with tempfile.TemporaryDirectory() as jtmp:
    jsonl_path = Path(jtmp) / "records.jsonl"
    long_plain = "p" * 80
    long_esc = "prefix_" + "a" * 40 + "\\\"mid\\n" + "b" * 40 + "\u00e9"
    rows = []
    for i in range(400):
        rows.append(
            json.dumps(
                {
                    "kind": "ev",
                    "big": long_plain if i % 2 == 0 else long_esc,
                    "nested": {"arr": [1, 2, {"s": "x" * 50, "f": 1.25e-3, "n": None, "t": True}]},
                    "items": [{"id": i % 7}],
                }
            )
        )
    # Add edge-case lines: escaped key, duplicate key, surrogate pair, trailing whitespace, non-object.
    rows.append('{"k\\"1": 1, "kind": "esc", "big": "' + "z" * 45 + '\\uD83D\\uDE00", "items": [{"id": 99}]}  ')
    rows.append('{"kind": "a", "kind": "b", "items": [{"id": 1}, {"id": 2}]}')
    rows.append('[1, 2, 3]')
    rows.append('{"kind": "big_str", "big": "' + "q" * 100 + '", "items": []}')
    jsonl_path.write_text("\n".join(rows) + "\n", encoding="utf-8")

    seen_keys = {}
    item_ids = {}
    for fline in jsonl_path.open(encoding="utf-8"):
        jobj = json.loads(fline)
        if isinstance(jobj, dict):
            for k in jobj:
                seen_keys[k] = seen_keys.get(k, 0) + 1
            for it in jobj.get("items", []):
                item_ids[it["id"]] = item_ids.get(it["id"], 0) + 1
    print("par_jsonl_keys:", sorted(seen_keys.items()))
    print("par_jsonl_ids:", sorted(item_ids.items()))
    print("par_jsonl_last_len:", len(fline))

    # Direct zero-copy parallel JSONL loop (no bare calls inside body).
    par_obj_path = Path(jtmp) / "records_obj.jsonl"
    par_obj_path.write_text("\n".join(rows[:-2] + [rows[-1]]) + "\n", encoding="utf-8")
    zkeys = {}
    zids = {}
    for zline in par_obj_path.open(encoding="utf-8"):
        zobj = json.loads(zline)
        for k in zobj:
            zkeys[k] = zkeys.get(k, 0) + 1
        for it in zobj.get("items", []):
            zids[it["id"]] = zids.get(it["id"], 0) + 1
    print("par_jsonl_zero_keys:", sorted(zkeys.items()))
    print("par_jsonl_zero_ids:", sorted(zids.items()))
    print("par_jsonl_zero_last_len:", len(zline))

    # Regression test: pure builtin used inside a subscript AugAssign target must still match.
    ztypes = {}
    for tline in par_obj_path.open(encoding="utf-8"):
        tobj = json.loads(tline)
        for k in tobj:
            ztypes[k] = ztypes.get(k, 0) + 1
        for it in tobj.get("items", []):
            tname = type(it["id"]).__name__
            ztypes[tname] = ztypes.get(tname, 0) + 1
    print("par_jsonl_type_keys:", sorted(ztypes.items()))

    # Check break + post-loop line variable + large parallel re.findall (>= 1 MB).
    for bline in jsonl_path.open(encoding="utf-8"):
        bobj = json.loads(bline)
        if bobj.get("kind") == "ev":
            break
    print("par_jsonl_break_len:", len(bline))

# Parallel SimpleAscii findall (> 1 MB input).
big_re_text = ("abcde:12345;xy" * 80000)
big_matches = re.findall(r"[^:;]+:[0-9]+", big_re_text)
print("par_re_count:", len(big_matches), big_matches[0], big_matches[-1])

# 12. Boolean regex tests (pattern + module search/match/fullmatch, ASCII + UTF-8, list comps).
bool_pat = re.compile(r"[^:;]*foo[^:;]*")
bool_samples = ["bar:baz", "a:foo:b", "foo", "éé:foo:é", "nope"]
print("bool_pat_search:", [s for s in bool_samples if bool_pat.search(s)])
print("bool_pat_match:", [s for s in bool_samples if bool_pat.match(s)])
print("bool_pat_full:", [s for s in bool_samples if bool_pat.fullmatch(s)])
print("bool_mod_search:", [s for s in bool_samples if re.search(r"foo", s)])
print("bool_mod_match:", [s for s in bool_samples if re.match(r"foo", s)])
print("bool_mod_full:", [s for s in bool_samples if re.fullmatch(r"foo", s)])

# 13. Nested list-of-dicts JSON subset projection (valid, dup keys, empty, non-dict fallback, syntax error).
with tempfile.TemporaryDirectory() as ntmp:
    nested_path = Path(ntmp) / "nested.jsonl"
    big_blob = "B" * 160
    nrows = [
        json.dumps(
            {
                "kind": "ok",
                "ignore": big_blob,
                "items": [
                    {"t": "a", "skip": {"k": big_blob, "arr": [1, 2, 3]}, "n": 1},
                    {"t": "b", "skip": "x\\\"y\\n" + "z" * 90, "n": 2},
                ],
            }
        ),
        '{"kind": "dup", "items": [{"t": "first", "skip": 123, "t": "second", "n": 3}, {}]}',
        '{"kind": "empty", "items": []}',
        '{"kind": "fallback_int", "items": [1, {"t": "c", "n": 4}]}',
        '{"kind": "fallback_bad", "items": [{"t": "ok", "skip": [1, }]}',
    ]
    nested_path.write_text("\n".join(nrows) + "\n", encoding="utf-8")
    nested_out = []
    nested_counts = {}
    for nline in nested_path.open(encoding="utf-8"):
        try:
            nobj = json.loads(nline)
            for nit in nobj.get("items", []):
                if isinstance(nit, dict):
                    key_t = nit.get("t", "NONE")
                    nested_counts[key_t] = nested_counts.get(key_t, 0) + nit.get("n", 0)
                else:
                    nested_out.append(("NON_DICT", nit))
        except json.JSONDecodeError as err:
            nested_out.append(("ERR", err.msg, err.pos))
    print("nested_counts:", sorted(nested_counts.items()))
    print("nested_out:", nested_out)

    # Guard: item variable read after the loop must NOT drop unmentioned keys.
    guard_path = Path(ntmp) / "guard.jsonl"
    guard_path.write_text(json.dumps({"items": [{"t": "a", "extra": 42}]}) + "\n", encoding="utf-8")
    for gline in guard_path.open(encoding="utf-8"):
        gobj = json.loads(gline)
        for git in gobj.get("items", []):
            _ = git.get("t")
        print("nested_guard:", sorted(git.items()))

# 14. Fused findall + filter comprehension (ASCII, UTF-8, and/or/not, in/not in, compiled, invalid regex fallback).
fused_text = "a:foo_1;b:bar_2;c:baz_3;d:qux_foo;e:é_foo;f:nope;"
fused_pat = r"[^:;]+:[^:;]+"
fused_sub = r"foo|baz"
print("fused_mod:", [m for m in re.findall(fused_pat, fused_text) if re.search(fused_sub, m) and ("_1" in m or "qux" in m)])
fused_c1 = re.compile(fused_pat)
fused_c2 = re.compile(fused_sub)
print("fused_comp:", [m for m in fused_c1.findall(fused_text) if fused_c2.search(m) and ("baz" not in m)])
print("fused_not:", [m for m in re.findall(fused_pat, fused_text) if not re.search(r"foo|bar", m)])
print("fused_empty:", [m for m in re.findall(r"ZZZ", fused_text) if re.search(r"[unclosed", m)])

# 15. Chained nested dict -> list-of-dicts projection + TypeOnly stubbing (all JSON types + fallbacks).
with tempfile.TemporaryDirectory() as ctmp:
    chained_path = Path(ctmp) / "chained.jsonl"
    blob = "S" * 180
    crows = [
        json.dumps(
            {
                "other": blob,
                "wrap": {
                    "drop": [1, 2, 3],
                    "items": [
                        {"kind": "str", "payload": blob + '\\"esc\\n', "x": 1},
                        {"kind": "int", "payload": 42, "x": 2},
                        {"kind": "float", "payload": 1.5e2, "x": 3},
                        {"kind": "bool", "payload": True, "x": 4},
                        {"kind": "false", "payload": False, "x": 5},
                        {"kind": "none", "payload": None, "x": 6},
                        {"kind": "list", "payload": [1, {"a": blob}], "x": 7},
                        {"kind": "dict", "payload": {"k": blob}, "x": 8},
                        {"kind": "missing"},
                    ],
                },
            }
        ),
        '{"wrap": {"items": [{"kind": "dup", "payload": "s", "payload": 99}]}}',
        '{"wrap": "not_a_dict"}',
        '{"wrap": {"items": [1, {"kind": "mix", "payload": [1, 2]}]}}',
        '{"wrap": {"items": [{"kind": "bad", "payload": [1, }]}}',
    ]
    chained_path.write_text("\n".join(crows) + "\n", encoding="utf-8")
    tcounts = {}
    kcounts = {}
    cfallbacks = []
    for cline in chained_path.open(encoding="utf-8"):
        try:
            cobj = json.loads(cline)
            w = cobj.get("wrap", {})
            if isinstance(w, dict):
                for cit in w.get("items", []):
                    if isinstance(cit, dict):
                        k = cit.get("kind")
                        kcounts[k] = kcounts.get(k, 0) + 1
                        tn = type(cit.get("payload")).__name__
                        tcounts[tn] = tcounts.get(tn, 0) + 1
                    else:
                        cfallbacks.append(("ND", cit))
            else:
                cfallbacks.append(("NW", w))
        except json.JSONDecodeError as err:
            cfallbacks.append(("ERR", err.msg, err.pos))
    print("chained_k:", sorted(kcounts.items()))
    print("chained_t:", sorted(tcounts.items()))
    print("chained_fb:", cfallbacks)

    # Pure direct loop (no isinstance / try) exercising loads_prescanned + Dict + ListOfDicts + TypeOnly.
    chained_pure = Path(ctmp) / "chained_pure.jsonl"
    chained_pure.write_text("\n".join(crows[:2]) + "\n", encoding="utf-8")
    pk, pt = {}, {}
    for pline in chained_pure.open(encoding="utf-8"):
        pobj = json.loads(pline)
        for ptop in pobj:
            pk[ptop] = pk.get(ptop, 0) + 1
        for pit in pobj.get("wrap", {}).get("items", []):
            pk[pit.get("kind")] = pk.get(pit.get("kind"), 0) + 1
            tn = type(pit.get("payload")).__name__
            pt[tn] = pt.get(tn, 0) + 1
    print("chained_pure_k:", sorted(pk.items()))
    print("chained_pure_t:", sorted(pt.items()))

# 16. Monotonic glob pruning (`if any(seg in p.parts for seg in (...)): continue`) + shadowed `any`.
with tempfile.TemporaryDirectory() as gtmp:
    groot = Path(gtmp)
    (groot / "keep").mkdir()
    (groot / "keep" / "a.py").write_text("1", encoding="utf-8")
    (groot / "skip_a" / "deep").mkdir(parents=True)
    (groot / "skip_a" / "deep" / "b.py").write_text("2", encoding="utf-8")
    (groot / "skip_b.py").write_text("3", encoding="utf-8")
    (groot / "skip_b").mkdir()
    (groot / "skip_b" / "c.py").write_text("4", encoding="utf-8")
    (groot / "nested" / "skip_a").mkdir(parents=True)
    (groot / "nested" / "skip_a" / "d.py").write_text("5", encoding="utf-8")
    (groot / "nested" / "e.py").write_text("6", encoding="utf-8")
    kept = []
    for gp in groot.glob("**/*.py"):
        if any(seg in gp.parts for seg in ("skip_a", "skip_b")):
            continue
        kept.append(str(gp.relative_to(groot)))
    print("glob_prune:", sorted(kept))
    # Root itself inside a skipped segment must yield nothing.
    kept_root = []
    for gp in (groot / "skip_a").glob("**/*.py"):
        if any(seg in gp.parts for seg in ("skip_a",)):
            continue
        kept_root.append(str(gp.relative_to(groot)))
    print("glob_prune_root:", sorted(kept_root))
    # Shadowed `any` must NOT prune.
    orig_any = any
    any = lambda it: False
    kept_shadow = []
    for gp in groot.glob("**/*.py"):
        if any(seg in gp.parts for seg in ("skip_a", "skip_b")):
            continue
        kept_shadow.append(str(gp.relative_to(groot)))
    any = orig_any
    print("glob_prune_shadow:", sorted(kept_shadow))

# 17. PivotMemmem regex prefilter (`[^x]*literal...` including overlapping literal & bounded lo/hi).
pm_text = "x" * 20 + "abNEEDLE_LONG_TEXTcd;aaabNEEDLE_LONG_TEXT;aaa;xNEEDLE_LONG_TEXTy;z"
print("pm_basic:", re.findall(r"[^;]*NEEDLE_LONG_TEXT[^;]*;", pm_text))
print("pm_overlap:", re.findall(r"[^a]*aa[a-z]", "bbaac daaae xaa"))
print("pm_bounded:", re.findall(r"[0-9]{1,3}TAG_HIT[a-z]+", "1234TAG_HITok 5TAG_HITyes TAG_HITno"))
# Double literal inside same negated segment + failing tail segment + start_offset semantics.
print("pm_double:", re.findall(r"[^;]*NEEDLE_LONG[^;]*;", "a;bNEEDLE_LONGcNEEDLE_LONGd;eNEEDLE_LONGf;gNEEDLE_LONGno_end"))

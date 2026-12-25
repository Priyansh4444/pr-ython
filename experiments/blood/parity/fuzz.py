#!/usr/bin/env python3
"""Random expressions and small programs, compared between CPython and Blood (and Rust with --rust).

Usage: parity/fuzz.py [--rust] [SEED] [COUNT]. Prints what differs, and how many were unsupported."""
import collections, pathlib, random, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent
run = {"__file__": str(HERE / "run.py")}
exec(compile((HERE / "run.py").read_text().replace("sys.exit(main())", ""), "run.py", "exec"), run)
rust = "--rust" in sys.argv
only_rust = "--only-rust" in sys.argv
numbers = [int(a) for a in sys.argv[1:] if a.isdigit()]
R = random.Random(numbers[0] if numbers else 1)
COUNT = numbers[1] if len(numbers) > 1 else 3000
INTS = ["0", "1", "-1", "2", "3", "7", "-5", "10", "255", "1000", "123456789", "-(2**40)", "2**62", "True", "False"]
FLOATS = ["0.0", "1.5", "-2.5", "0.1", "1e16", "1e-7", "3.0", "-0.0", "1e300", "123.456", "2.675", "float('inf')", "float('nan')"]
STRS = ["''", "'a'", "'abc'", "'Hello World'", "' x y '", "'a,b,c'", "'été'", "'12'", "'-3.5'", "'aaa'", "'a\\nb'", "'日本'", "\"it's\"", "'%s-%d'", "'{}'", "'x' * 30"]
LISTS = ["[]", "[1, 2, 3]", "[3, 1, 2]", "['b', 'a']", "[1.5, 2]", "[[1], [2, 3]]", "list(range(10))", "[(1, 'a'), (0, 'b')]", "[None, True]", "[0] * 5"]
TUPLES = ["()", "(1,)", "(1, 2)", "('a', 2.5, None)", "(3, 1, 2)", "((1, 2), (3, 4))"]
DICTS = ["{}", "{'a': 1}", "{'a': 1, 'b': [2]}", "{1: 'x', 2: 'y', 3.5: None}", "{(1, 2): 3}", "{i: i * i for i in range(12)}"]
SETS = ["set()", "{1, 2, 3}", "{3, 4, 50, 17, 33}", "frozenset([1, 2])", "{(1, 2), 5}", "{i * 7 for i in range(9)}"]
KINDS = {"int": INTS, "float": FLOATS, "str": STRS, "list": LISTS, "tuple": TUPLES, "dict": DICTS, "set": SETS}
SPECS = ["", "5", "<8", ">8", "^9", "*^9", "05", "+", ",", "x", "#x", "b", "o", ".2f", "10.3f", "e", ".3e", "g", ".3g", "%", ".1%", "s", ".2", "d", "+.1f", "08.2f", ",.2f", "_", "c", "#b", "=+7", "n", "G", "E", "020,.3f", "x<6", " "]
def value(kind=None, depth=0):
    kind = kind or R.choice(list(KINDS))
    if depth < 2 and R.random() < .25: return expression(kind, depth + 1)
    return R.choice(KINDS[kind])
def any_(d): return value(None, d)
def index(d): return R.choice(["0", "1", "-1", "2", "5", "-4", value("int", d)])
def piece(d): return ":".join(R.choice(["", "", index(d)]) for _ in range(R.choice([2, 3])))
STR_METHODS = ["upper()", "lower()", "title()", "capitalize()", "swapcase()", "strip()", "lstrip()", "rstrip({s})", "strip({s})", "split()", "split({s})", "split({s}, {i})", "rsplit({s}, {i})", "rsplit(None, {i})", "split(None, {i})", "splitlines()", "splitlines(True)", "find({s})", "rfind({s})", "index({s})", "count({s})", "find({s}, {i})", "find({s}, {i}, {i})", "count({s}, {i})", "replace({s}, {s})", "replace({s}, {s}, {i})", "startswith({s})", "endswith({s})", "startswith({s}, {i})", "startswith(('a', 'H'))", "join({l})", "join(['x', 'y'])", "center({w})", "ljust({w}, '.')", "rjust({w})", "zfill({w})", "partition({s})", "rpartition({s})", "isalpha()", "isdigit()", "isalnum()", "isspace()", "isupper()", "islower()", "istitle()", "isidentifier()", "isprintable()", "isascii()", "expandtabs()", "removeprefix({s})", "removesuffix({s})", "format({a}, {a})", "casefold()"]
def fill(t, d):
    while "{" in t.replace("{}", ""):
        at = t.index("{"); k = t[at + 1]
        new = {"s": lambda: value("str", d), "i": lambda: index(d), "l": lambda: value("list", d), "w": lambda: R.choice(["0", "5", "12", "-1"]), "a": lambda: any_(d)}[k]()
        t = t[:at] + "(" + new.replace("{", "\1") + ")" + t[at + 3:]
    return t.replace("\1", "{")
LIST_METHODS = ["append({a})", "extend({l})", "insert({i}, {a})", "pop()", "pop({i})", "index({a})", "count({a})", "remove({a})", "reverse()", "sort()", "sort(reverse=True)", "sort(key=str)", "copy()", "clear()"]
DICT_METHODS = ["get({a})", "get({a}, {a})", "pop({a})", "pop({a}, {a})", "setdefault({a}, {a})", "keys()", "values()", "items()", "popitem()", "copy()", "update(a=1)", "update([(1, 2)])", "clear()"]
SET_METHODS = ["union({l})", "intersection({l})", "difference({l})", "symmetric_difference({l})", "issubset({l})", "issuperset({l})", "isdisjoint({l})", "add({a})", "discard({a})", "remove({a})", "pop()", "update({l})", "copy()", "difference_update({l})", "intersection_update({l})"]
CALLS = ["len({a})", "sorted({a})", "sorted({a}, reverse=True)", "sorted({a}, key=str)", "min({a})", "max({a})", "max({a}, {a})", "sum({a})", "abs({a})", "round({a})", "round({a}, {i})", "int({a})", "float({a})", "str({a})", "repr({a})", "bool({a})", "list({a})", "tuple({a})", "set({a})", "dict({a})", "list(enumerate({a}))", "list(zip({a}, {a}))", "list(reversed({a}))", "any({a})", "all({a})", "divmod({a}, {a})", "hash({a})", "type({a})", "chr({i})", "ord({s})", "bin({a})", "hex({a})", "isinstance({a}, int)", "list(map(str, {a}))", "range({i}, {i})", "list(range({i}, {w}, 2))", "pow({a}, {i})", "pow({i}, {i}, {i})", "ascii({a})", "list(filter(None, {a}))", "int({s}, {w})", "frozenset({a})", "callable({a})", "next(iter({a}))", "dict.fromkeys({a})"]
def expression(kind, d=0):
    r = R.random()
    if r < .35:
        op = R.choice(["+", "-", "*", "/", "//", "%", "**", "<<", ">>", "&", "|", "^"])
        a, b = value(kind, d), (value(kind, d) if R.random() < .75 else any_(d))
        if op in ("**", "<<", "*") : b = R.choice(["0", "1", "2", "3", "-1", "0.5"]) if op != "*" or kind not in ("int", "float") else b
        return f"(({a}) {op} ({b}))"
    if r < .45: return f"(({any_(d)}) {R.choice(['==', '!=', '<', '<=', '>', '>=', 'in', 'not in'])} ({any_(d)}))"
    if r < .5: return f"({R.choice(['-', '+', '~', 'not '])}({value(kind, d)}))"
    if r < .6: return f"(lambda v: v[{piece(d) if R.random() < .6 else index(d)}])({value(kind, d)})"
    if r < .78:
        table = {"str": STR_METHODS, "list": LIST_METHODS, "dict": DICT_METHODS, "set": SET_METHODS}.get(kind)
        if table: return f"(lambda v: (v.{fill(R.choice(table), d)}, v))({value(kind, d)})"
    if r < .88: return fill(R.choice(CALLS), d)
    if r < .95: return f"format({value(R.choice(['int', 'float', 'str', kind]), d)}, {R.choice(SPECS)!r})"
    return f"({R.choice(['%d', '%5.2f', '%s', '%r', '%x', '%-6s|', '%05d', '%e', '%g', '%i', '%c', '%+d', '%.3s', '%%', '%o', '%#x'])!r} % ({any_(d)},))"
template = "import sys, signal, resource\nresource.setrlimit(resource.RLIMIT_AS, (1 << 30, 1 << 30))\nclass Slow(BaseException): pass\ndef slow(*a): raise Slow\nsignal.signal(signal.SIGALRM, slow)\nsys.set_int_max_str_digits(0)\nimport json\nout = []\nfor e in json.load(sys.stdin):\n    signal.alarm(1)\n    try: r = 'ok ' + repr(eval(e))\n    except (Slow, MemoryError): r = None\n    except Exception as x: r = type(x).__name__ + ' | ' + str(x)\n    signal.alarm(0)\n    if r and len(r) > 100000: r = None\n    out.append(r)\nprint(json.dumps(out))"
import json, warnings
warnings.simplefilter("error")
cases = []
while len(cases) < COUNT:
    e = expression(R.choice(list(KINDS)))
    try: compile(e, "e", "eval")
    except (SyntaxError, SyntaxWarning): continue
    cases.append(e)
given = subprocess.run([run["PYTHON"], "-W", "ignore", "-c", template], input=json.dumps(cases), capture_output=True, text=True)
assert given.returncode == 0, given.stderr
expected = json.loads(given.stdout)
bad = 0; reasons = collections.Counter(); totals = collections.Counter()
for e, want in zip(cases, expected):
    if want is None: totals['skipped'] += 1; continue
    code = f"try: r = 'ok ' + repr({e})\nexcept Exception as x: r = type(x).__name__ + ' | ' + str(x)\nprint(r)"
    for name, binary in ([] if only_rust else [("blood", run["BLOOD"])]) + ([("rust", run["RUST"])] if rust or only_rust else []):
        try: r = subprocess.run([binary, "--native", "-c", code], capture_output=True, text=True, env=run["ENV"], stdin=subprocess.DEVNULL, timeout=8)
        except subprocess.TimeoutExpired: print(f"{name}: TIMEOUT {e}"); totals[name, "TIMEOUT"] += 1; continue
        if "not runnable natively" in r.stderr:
            totals[name, "unsupported"] += 1
            if name == "blood": reasons[r.stderr.strip()[33:]] += 1
        elif r.stdout == want + "\n" and r.returncode == 0: totals[name, "match"] += 1
        else:
            totals[name, "MISMATCH"] += 1; bad += 1
            if bad < 80: print(f"{name}: {e}\n   want {want[:200]}\n   got  {r.stdout[:200].rstrip() or r.stderr[:160]}")
print(dict(totals)); print(reasons.most_common(25))

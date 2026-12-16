"""Every operator and common function on every pair of value types, natively and in CPython.

    python3 tools/matrix.py target/release/pr-ython [filter]

The expressions run in batches. One that is handed off ends its batch, which goes on behind it in
a new process, so it hides no other. An approximated error message is handed off too. Prints the
expressions with different results. JOBS is the number of batches at a time. Run it with the
release whose messages are in question.

An expression may follow statements: `a += b; a`. Two spaces separate the entries of each list.
"""
import contextlib
import functools
import io
import itertools
import multiprocessing
import os
import re
import subprocess
import sys
import tempfile

SETUP = """\
import base64, bisect, copy, fnmatch, functools, hashlib, heapq, itertools, json, math, operator, os, re, shlex, statistics, string, textwrap
from collections import Counter, OrderedDict, defaultdict, deque
from dataclasses import asdict, astuple, dataclass, is_dataclass
from functools import partial
from pathlib import Path
from types import SimpleNamespace
class Plain:
    def __init__(self, k=1): self.k = k
    def __repr__(self): return f"Plain({self.k})"
class Equal(Plain):
    def __eq__(self, other): return isinstance(other, Plain) and self.k == other.k
    def __lt__(self, other): return self.k < other.k
    def __len__(self): return self.k
    def __getitem__(self, i): return [self.k][i]
    def __add__(self, other): return ("add", other)
    def __radd__(self, other): return ("radd", other)
@dataclass(order=True)
class Point:
    x: int
    y: object = None
class Odd(Exception): pass
class Truth:
    def __init__(self, n): self.n = n
    def __repr__(self): return f"Truth({self.n})"
    def __bool__(self): return self.n > 1
    def __call__(self, *args): return args
class Items:
    def __init__(self, *items): self.items = items
    def __repr__(self): return f"Items{self.items}"
    def __str__(self): return "items"
    def __iter__(self): return iter(self.items)
    def __contains__(self, item): return item == 1
def double(x): return x * 2
"""


def entries(text):
    return [entry for line in text.splitlines() for entry in line.strip().split("  ")]


VALUES = entries("""\
None  True  0  3  -2  2**70  0.0  2.5  float("inf")  ""  "ab"  "é%s"  b""  b"ab"  []  [1, 2]  ["b", "a"]  [[1], (2,)]  ()  (1, 2)  ("a",)
{}  {1: 2}  {"a": [1]}  set()  {1, 2}  frozenset([1])  range(3)  range(0)  Counter("aab")  defaultdict(int, {1: 2})  OrderedDict([(1, 2)])
deque([1, 2])  deque([], 3)  {1: 2}.keys()  {1: 2}.values()  {1: 2}.items()  Path("a/b")  SimpleNamespace(a=1)  Plain()  Equal()  Equal(2)
Point(1)  Point(1, [2])  [Equal()]  (1, Equal())  {1: Equal()}  int  str  Plain  ValueError("x")  Odd("x")  ValueError  len  Ellipsis
re.match("a", "ab")  re.compile("a")  iter([1, 2])  (x for x in [1, 2])  zip([1], "a")""")
MORE = entries("""\
1  -1  256  10**15  2**63 - 1  -2**63  2**63  -2**70  10**30  -0.0  0.1  -1.5  1e16  1e-7  1e300  float("nan")  -float("inf")
"a"  "Hello World"  " \\t x\\n"  "ÀÉ ß"  "日本語"  "a,b,,c"  "12"  "-7"  "1_0"  "1e5"  "nan"  "0x1F"  "%d"  "{}"  "a\\nb\\r\\nc"  "٣"  "😀'\\""  "a/b.c"  "[1, 2]"
b"\\xff\\x00"  b" a b\\n"  b"12"  [3, 1, 2]  [None, True, 2.5]  [[1, [2]], {"k": [1]}]  ["a", "b", "a"]  [(1, 2), (3, 4)]  [("a", 1)]  [0.5, 1]
[float("nan")]  [2**70, 1]  ["é", ""]  [b"a"]  (3, 1)  (1, "a", None)  ((1, 2), [3])  ("a", "b")  {"b": 1, "a": {"c": [None]}}  {(1, 2): "t", None: 0}
{0: 1.5}  {"a"}  {1, 2, 3, 10}  {(1, 2)}  frozenset()  range(10, 0, -3)  range(1, 2)  Counter()  Counter({"a": 2.5, "b": -1})  OrderedDict(a=1)
defaultdict(list)  OrderedDict(a=1).items()  {"a": 1}.keys()  {"a": [1]}.items()  {}.values()  Path()  Path("/")  Path("/usr/x.tar.gz")  Path("é b")
Truth(1)  Truth(2)  Items(1, 2)  Items(("a", 1))  SimpleNamespace()  Point  list  dict  type(None)  Path  Counter  object  ValueError()  ValueError(1, "a")
KeyError("k")  Odd(1, 2)  SystemExit(3)  StopIteration(1)  NotImplemented  print  zip  json.dumps  os.getcwd  itertools.chain  double  Plain().__repr__  [].append
"-".join  partial(int, base=2)  operator.itemgetter(0)  lambda: 1  json  iter("ab")  iter("é")  iter(())  iter(b"a")  iter(range(2))  iter({1: 2})  iter({1: 2}.items())
iter({1})  iter(deque([1]))  reversed([1, 2])  reversed((1, 2))  enumerate("ab")  map(str, [1])  filter(None, [0, 1])  itertools.chain([1], [2])""")
# A few of each kind, which all of MORE are paired with.
SOME = entries("""\
None  True  0  3  -2  2**70  2.5  float("inf")  ""  "ab"  "a"  b"a"  [1, 2]  ["b", "a"]  (1, 2)  ("a",)  {1: 2}  {"a": [1]}  {1, 2}  Path("a/b")  Plain()  Equal()
int  len  iter([1, 2])""")
FEW = entries("""None  1  -2  2.5  ""  "a"  b"a"  [1, 2]  ("a",)  {"a": [1]}""")

BINARY = entries("""\
a + b  a - b  a * b  a / b  a // b  a % b  a ** b  a << b  a >> b  a & b  a | b  a ^ b  a @ b  a == b  a != b  a < b  a <= b  a > b  a >= b  a is b  a in b  a not in b
a += b; a  a -= b; a  a *= b; a  a /= b; a  a //= b; a  a %= b; a  a **= b; a  a <<= b; a  a &= b; a  a |= b; a  a ^= b; a  a @= b; a
a[b]  a[b] = 1; a  del a[b]; a  a[b:]  a[:b]  a[::b]  a[b:] = [7]; a  a[:] = b; a  del a[b:]; a  a[b] += 1; a  a and b  a or b  [a] == [b]  [a] < [b]  (1, a) < (1, b)  {1: a} == {1: b}
isinstance(a, type(b))  isinstance(a, b)  issubclass(a, b)  max(a, b)  min(a, b)  [*a, *b]  {*a, *b}  {**a, **b}  {a: b}  {a, b}  f"{a}{b}"  "%s" % (a,) + "%r" % (b,)  divmod(a, b)  pow(a, b)
getattr(a, "x", b)  list(zip(a, b))  [a, b].index(b)  sorted([a, b])  sorted(a, key=b)  sum(a, b)  round(a, b)  int(a, b)  next(a, b)  dict.fromkeys(a, b)
heapq.heappushpop([a], b)  operator.itemgetter(a)(b)  math.gcd(a, b)  format(a, b)  str(a, b)  bytes(a, b)  json.dumps([a, b])  json.dumps({a: b})  copy.copy(a) == b  functools.reduce(a, b)
(lambda x, y=b: (x, y))(a)  a if b else 0  enumerate(a, b)  list(enumerate(a, b))  list(map(a, b))  (lambda l: (l.__setitem__(a, b), l))({})  deque(a, b)  [1, 2, 3][a:b]
"abcd"[a:b]  x = [1, 2, 3]; x[a:b] = [0]; x  a(b)  range(a, b)  print(a, end=b)  raise a from b""")
UNARY = entries("""\
-a  +a  ~a  not a  bool(a)  len(a)  str(a)  repr(a)  ascii(a)  int(a)  float(a)  list(a)  tuple(a)  set(a)  frozenset(a)  dict(a)  sorted(a)  sorted(a, reverse=True)  reversed(a)  list(reversed(a))
sum(a)  min(a)  max(a)  any(a)  all(a)  abs(a)  round(a)  hash(a) == hash(a)  type(a)  type(a).__name__  callable(a)  chr(a)  ord(a)  hex(a)  oct(a)  bin(a)  bytes(a)  range(a)  next(a)  iter(a)
list(iter(a))  list(enumerate(a))  list(zip(a, a))  [x for x in a]  {x for x in a}  {x: 1 for x in a}  [*a]  a()  a(1)  a(1, 2)  a[0]  a[-1]  a[1:]  a[::-1]  a[None]  a["a"]
x, y = a; (x, y)  x, *y = a; (x, y)  [x, y] = a; x  x = None; for x in a: pass; x  a[0] = 1; a  del a[0]; a  a.x = 1; a.x  a.k  a.name  a.args  a.__class__.__name__  vars(a)  dir(a) == 1  id(a) == id(a)
f"{a:>8}"  f"{a:.2f}"  f"{a:d}"  f"{a:,}"  f"{a:08}"  f"{a:x}"  f"{a:e}"  f"{a:g}"  f"{a:%}"  f"{a:s}"  f"{a:^9.3}"  f"{a!r:>12}"  f"{a!s}"  f"{a=}"
"%d" % a  "%5.1f" % a  "%s" % a  "%r|%s" % a  "%x" % a  "%c" % a  "%(a)s" % a  "%-5s|" % a  "%05d" % a  "%.2e" % a  "%*d" % (a, 5)  "{}".format(a)  "{0[0]}".format(a)  "{0.x}".format(a)  "{a}".format(a=a)
"{:>5}{}".format(a, 1)  "é".join(a)  "ab".center(a)  "ab".ljust(a)  "ab" * a  a * 2  a + 1  a + "x"  1 + a  a == a  a != a  a is a  a is None  a in [a]  a in {1: 1}  a < 1  a > "a"  a and 1
isinstance(a, (int, str))  isinstance(a, object)  hasattr(a, "x")  hasattr(a, "__len__")  getattr(a, "x")  setattr(a, "x", 1) or a.x  getattr(a, "x", None)  (lambda *r: r)(*a)  (lambda **r: r)(**a)  str.upper(a)
print(a)  print(a, sep=a)  print(a, file=a)  raise a  assert a  assert 0, a  with a: pass  with a as x: pass  try: raise ValueError\\nexcept a: pass
Counter(a)  Counter(a).most_common()  deque(a)  deque(a, 1)  OrderedDict(a)  defaultdict(a)  defaultdict(None, a)  Path(a)  Path("x", a)  Path("x") / a  a / "x"  SimpleNamespace(**a)  partial(a)
json.dumps(a)  json.dumps(a, indent=1)  json.dumps(a, sort_keys=True)  json.dumps(a, ensure_ascii=False)  json.dumps(a, default=str)  json.dumps(a, separators=(",", ":"))  json.dumps({"k": a})  json.dumps({a: 1})  json.loads(a)
json.loads(json.dumps(a))  copy.copy(a)  copy.deepcopy(a)  copy.copy(a) is a  asdict(a)  astuple(a)  is_dataclass(a)
heapq.heapify(a) or a  heapq.heappop(a)  bisect.bisect([1, 2], a)  list(itertools.chain(a, [1]))  list(itertools.chain.from_iterable(a))  list(map(str, a))  list(map(len, a))  list(filter(None, a))  functools.reduce(operator.add, a)""")
# Called with each value, as `name(a)`.
ONE = entries("""\
enumerate  zip  filter  map  math.sqrt  math.isqrt  math.floor  math.ceil  math.trunc  math.log  math.log2  math.log10  math.log1p  math.exp  math.expm1  math.fabs  math.isnan  math.isinf  math.isfinite  math.gcd
math.lcm  math.factorial  math.sin  math.cos  math.tan  math.asin  math.acos  math.atan  math.sinh  math.cosh  math.tanh  math.perm  math.comb  math.prod  math.degrees  math.radians  math.fsum
os.path.join  os.path.exists  os.path.isfile  os.path.isdir  os.path.basename  os.path.dirname  os.path.split  os.path.splitext  os.path.abspath  os.path.normpath  os.path.realpath
os.path.expanduser  os.path.isabs  os.path.relpath  os.path.commonprefix  os.fspath  os.getenv  re.compile  re.escape  operator.itemgetter  operator.attrgetter  operator.not_  operator.truth
functools.partial  functools.cache  functools.lru_cache  functools.wraps  statistics.mean  statistics.fmean  statistics.median  statistics.median_low  statistics.mode  statistics.multimode
textwrap.dedent  string.capwords  base64.b64encode  base64.b64decode  hashlib.md5  hashlib.sha256  shlex.quote  shlex.split  shlex.join
list itertools.islice  list itertools.pairwise  list itertools.product  list itertools.permutations  list itertools.groupby  list itertools.accumulate  list itertools.zip_longest
itertools.count  itertools.repeat  itertools.chain""")
# Called with two values, as `name(a, b)`. `list name` lists what the function returns.
TWO = entries("""\
isinstance  hasattr  getattr  pow  math.pow  math.log  math.atan2  math.copysign  math.comb  math.perm  math.lcm  math.isclose  os.path.join  os.path.relpath  os.getenv  re.compile  re.match  re.search  re.fullmatch  re.findall
re.split  operator.add  operator.sub  operator.mul  operator.truediv  operator.mod  operator.and_  operator.or_  operator.eq  operator.lt  operator.ge  operator.contains  operator.getitem  operator.concat
functools.partial  bisect.bisect  bisect.bisect_left  bisect.insort  heapq.heappush  heapq.heapreplace  textwrap.indent  string.capwords  fnmatch.fnmatch  fnmatch.filter  json.dumps  json.loads  statistics.mean
heapq.nsmallest  heapq.nlargest  list itertools.islice  list itertools.product  list itertools.permutations  list itertools.combinations  list itertools.combinations_with_replacement  list itertools.groupby
list itertools.accumulate  list itertools.zip_longest  list itertools.batched  list itertools.compress  list itertools.starmap  list itertools.takewhile  list itertools.dropwhile  list itertools.repeat  list itertools.chain
list map  list filter  list zip  itertools.count  set  list  dict  len  sorted  print  Path  Counter  OrderedDict""")
THREE = entries("""re.sub  re.search  pow  getattr  range  functools.reduce  list itertools.islice  bisect.bisect  int  str  sum  max  list map  textwrap.indent""")
# Attributes that write files, print what differs between runs, or never end.
SKIPPED = set("""chmod hardlink_to mkdir open rename rmdir symlink_to touch unlink write_bytes write_text home cwd glob rglob iterdir stat lstat""".split())


# Numbers no program asks for that many of, and what would try to count to them.
HUGE = {"10**15", "2**63 - 1", "2**63", "10**30", "2**70", "-2**63", "-2**70"}
COUNTS = re.compile(r"[*]|<<|pow|factorial|comb|perm|repeat|center|just|zfill|tabs|to_bytes|bytes|product|indent|round")
# These outlive the expression that changes them.
SHARED = {"Plain", "Point", "json", "json.dumps", "double"}


def wanted(e, *values):
    return not (COUNTS.search(e) and HUGE.intersection(values) or SHARED.intersection(values) and re.search(r"a[.]x = |setattr", e))


def attributes():
    """The names pr-ython knows as attributes of some object."""
    source = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../src/py/mod.rs")).read()
    return [name for name in re.findall(r'"(\w+)"', source.split("const ATTRS")[1].split("];")[0]) if name not in SKIPPED]


def call(name, *args):
    inner, outer = (name[5:], "list({})") if name.startswith("list ") else (name, "{}")
    return outer.format(f"{inner}({', '.join(args)})")


def paired(values, few):
    return list(dict.fromkeys([*itertools.product(values, values), *itertools.product(MORE, few), *itertools.product(few, MORE)]))


def expressions():
    everything = VALUES + MORE
    for e in UNARY + [call(name, "a") for name in ONE]:
        yield from ((e, a) for a in everything)
    pairs = paired(VALUES, SOME)
    for e in BINARY:
        for a, b in pairs:
            yield e, a, b
    pairs = paired(SOME, FEW)
    for name in TWO:
        yield from ((call(name, "a", "b"), a, b) for a, b in pairs)
    for name in THREE:
        yield from ((call(name, "a", "b", "c"), a, b, c) for a in SOME for b in FEW for c in FEW)
    for a in everything:
        value = eval(a, scope())
        for name in attributes():
            yield f"a.{name}", a
            try:
                found = getattr(value, name)
            except Exception:
                continue
            if callable(found):
                yield f"a.{name}()", a
                yield from ((f"a.{name}(b)", a, b) for b in SOME)
                yield from ((f"a.{name}(b, c)", a, b, c) for b in FEW for c in FEW)


def program(e, *values):
    """Prints what the last expression gives, its items where they are in a fixed order."""
    *before, e = e.replace("\\n", "\n").split("; ")
    if re.match("(raise|assert|with|try|for)\\b", e):
        before, e = [*before, e], "0"
    lines = [line for part in before for line in part.split("\n")]
    return (
        "".join(f"{name} = {value}\n" for name, value in zip("abc", values))
        + "try:\n" + "".join(f"    {line}\n" for line in lines)
        + f"    r = {e}\n    print(type(r).__name__, r if type(r).__name__ in SHOWN else '')\n"
        "except BaseException as x:\n    print(type(x).__name__, x)\n"
    )


SHOWN = (
    "NoneType bool int float str bytes list tuple dict set frozenset range Counter defaultdict OrderedDict deque dict_keys dict_values dict_items "
    "PosixPath SimpleNamespace Plain Equal Point Truth Items ValueError Odd ellipsis"
).split()


# What separates the output of two expressions.
MARK = "\x1e\n"
BATCH = 64


@functools.cache
def scope():
    names = {"__name__": "__main__"}
    exec(SETUP, names)
    return {**names, "SHOWN": SHOWN}


def reference(case):
    with contextlib.redirect_stdout(io.StringIO()) as text, contextlib.redirect_stderr(text):
        exec(program(*case), dict(scope()))
    return text.getvalue()


def native(binary, cases):
    """What each case prints, or None for those handed off."""
    setup = SETUP + f"import sys\nSHOWN = {SHOWN}\n"
    results = []
    while cases:
        source = setup + f"print({MARK!r}, end='')\nsys.stdout.flush()\n".join(["", *(program(*case) for case in cases), ""])
        done = subprocess.run([binary, "--native", "-c", source], capture_output=True, timeout=120)
        out, errors = done.stdout.decode(), done.stderr.decode()
        _, *finished, rest = out.split(MARK) if MARK in out else ["", ""]
        results += finished
        cases = cases[len(finished) :]
        if cases:
            handed_off = "PRY006" in errors or "cannot continue natively" in errors
            results.append(None if handed_off else f"{rest}{errors}")
            cases = cases[1:]
    return results


STRINGS = r"""(?:b?'(?:[^'\\]|\\.)*'|b?"(?:[^"\\]|\\.)*")"""


def ordered(text):
    """Sets of strings with their items in order: CPython shows them in a random one."""
    return re.sub(rf"{{{STRINGS}(?:, {STRINGS})*}}", lambda found: str(sorted(re.findall(STRINGS, found[0]))), text)


def compare(binary, cases):
    with tempfile.TemporaryDirectory() as work, contextlib.chdir(work):
        found = native(binary, cases)
        pairs = [(case, reference(case), got) for case, got in zip(cases, found) if got is not None]
    return len(cases), len(pairs), [pair for pair in pairs if pair[1] != pair[2] and ordered(pair[1]) != ordered(pair[2])]


def batches(text):
    cases = [case for case in expressions() if text in case[0] and wanted(*case)]
    return [cases[start : start + BATCH] for start in range(0, len(cases), BATCH)]


def main():
    binary = os.path.abspath(sys.argv[1])
    text = sys.argv[2] if len(sys.argv) > 2 else ""
    if native(binary, [("0",)]) != ["int 0\n"]:
        sys.exit("SETUP does not run natively")
    total = ran = different = 0
    with multiprocessing.get_context("fork").Pool(int(os.environ.get("JOBS", "2"))) as pool:
        for cases, found, pairs in pool.imap(functools.partial(compare, binary), batches(text)):
            total += cases
            ran += found
            different += len(pairs)
            for case, want, got in pairs:
                print(case, "\n  CPython:", repr(want)[:200], "\n  native: ", repr(got)[:200])
    print(f"{total} expressions, {ran} native, {different} different")
    sys.exit(different > 0)


if __name__ == "__main__":
    main()

"""Every operator and common function on every pair of value types, natively and in CPython.

    python3 tools/matrix.py target/release/pr-ython [filter]

Each expression runs natively on its own, so one that is handed off hides no other. An
approximated error message is handed off too. Prints the expressions with different results.
"""
import concurrent.futures
import contextlib
import io
import os
import subprocess
import sys
import tempfile

SETUP = """\
import copy, functools, heapq, itertools, json, math, operator, os, re
from collections import Counter, OrderedDict, defaultdict, deque
from dataclasses import dataclass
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
"""
VALUES = """\
None|True|0|3|-2|2**70|0.0|2.5|float("inf")|""|"ab"|"é%s"|b""|b"ab"|[]|[1, 2]|["b", "a"]|[[1], (2,)]|()|(1, 2)|("a",)|{}|{1: 2}|{"a": [1]}|set()|{1, 2}\
|frozenset([1])|range(3)|range(0)|Counter("aab")|defaultdict(int, {1: 2})|OrderedDict([(1, 2)])|deque([1, 2])|deque([], 3)|{1: 2}.keys()|{1: 2}.values()|{1: 2}.items()\
|Path("a/b")|SimpleNamespace(a=1)|Plain()|Equal()|Equal(2)|Point(1)|Point(1, [2])|[Equal()]|(1, Equal())|{1: Equal()}|int|str|Plain|ValueError("x")|Odd("x")|ValueError|len|Ellipsis\
|re.match("a", "ab")|re.compile("a")|iter([1, 2])|(x for x in [1, 2])|zip([1], "a")""".split("|")
BINARY = """\
a + b|a - b|a * b|a / b|a // b|a % b|a ** b|a << b|a & b|a | b|a ^ b|a @ b|a == b|a != b|a < b|a >= b|a is b|a in b|a not in b|a[b]|a and b|a or b|[a] == [b]|(1, a) < (1, b)\
|isinstance(a, type(b))|max(a, b)|[*a, *b]|{**a, **b}|{a: b}|{a, b}|f"{a}{b}"|"%s" % (a,) + "%r" % (b,)|divmod(a, b)|pow(a, b)|getattr(a, "x", b)|list(zip(a, b))|[a, b].index(b)|a.get(b)\
|a.join(b)|a.update(b) or a|a.extend(b) or a|a.append(b) or a|a.index(b)|a.count(b)|a.remove(b) or a|a.union(b)|a.pop(b)|a.split(b)|a.startswith(b)|a.replace(b, b)|sorted([a, b])\
|sorted(a, key=b)|sum(a, b)|round(a, b)|int(a, b)|next(a, b)|dict.fromkeys(a, b)|heapq.heappushpop([a], b)|operator.itemgetter(a)(b)|math.gcd(a, b)|format(a, b)|str(a, b)|json.dumps([a, b])\
|copy.copy(a) == b|functools.reduce(a, b)|(lambda x, y=b: (x, y))(a)|a if b else 0|enumerate(a, b)|list(map(a, b))|(lambda l: (l.__setitem__(a, b), l))({})|deque(a, b)|[1, 2, 3][a:b]|"abcd"[a:b]""".replace("|b|", "\x00").replace("a | b", "a \x01 b").split("|")
UNARY = """\
-a|+a|~a|not a|bool(a)|len(a)|str(a)|repr(a)|int(a)|float(a)|list(a)|tuple(a)|set(a)|frozenset(a)|dict(a)|sorted(a)|reversed(a)|list(reversed(a))|sum(a)|min(a)|max(a)|any(a)|all(a)|abs(a)\
|round(a)|hash(a) == hash(a)|type(a)|type(a).__name__|callable(a)|chr(a)|ord(a)|hex(a)|bytes(a)|range(a)|next(a)|list(enumerate(a))|list(zip(a, a))|[x for x in a]|{x: 1 for x in a}|[*a]|a()|a(1)|a[0]\
|a[-1]|a[1:]|a[::-1]|a.k|a.name|a.args|a.keys()|a.items()|list(a.values())|a.copy()|a.clear() or a|a.pop()|a.upper()|a.strip()|a.sort() or a|a.reverse() or a|a.most_common()|a.real|a.bit_length()\
|f"{a:>8}"|f"{a:.2f}"|f"{a:d}"|f"{a!r:>12}"|"%d" % a|"%5.1f" % a|"{}".format(a)|"{0[0]}".format(a)|json.dumps(a)|json.dumps(a, indent=1)|copy.copy(a)|copy.deepcopy(a)|math.sqrt(a)|math.floor(a)|iter(a) is a\
|Counter(a)|deque(a)|OrderedDict(a)|defaultdict(a)|Path(a)|os.path.join(a, "x")|print(a)|print(a, sep=a)|(lambda *r: r)(*a)|(lambda **r: r)(**a)|list(itertools.chain(a, [1]))|list(map(str, a))\
|list(filter(None, a))|heapq.nsmallest(1, a)|heapq.heapify(a) or a|bool(a) is (not not a)|hasattr(a, "__len__")|a.__class__.__name__|vars(a)|dir(a) == 1|id(a) == id(a)|isinstance(a, (int, str))|str.upper(a)|raise_(a)"""
UNARY = UNARY.split("|")


def expressions():
    for e in UNARY:
        for a in VALUES:
            yield e, a, None
    for e in BINARY:
        e = e.replace("\x01", "|")
        for a in VALUES:
            for b in VALUES:
                if b != "2**70" or "pow" not in e and "**" not in e:
                    yield e, a, b


def program(e, a, b):
    bind = f"a = {a}\n" + (f"b = {b}\n" if b is not None else "")
    return (
        bind + f"try:\n    r = {e}\n    print(type(r).__name__, r if type(r).__name__ in SHOWN else '')\n"
        "except Exception as x:\n    print(type(x).__name__, x)\n"
    )


SHOWN = (
    "NoneType bool int float str bytes list tuple dict set frozenset range Counter defaultdict OrderedDict deque dict_keys dict_values dict_items "
    "PosixPath SimpleNamespace Plain Equal Point ValueError Odd ellipsis"
).split()


def reference(cases):
    scope = {"__name__": "__main__"}
    exec(SETUP, scope)
    scope["SHOWN"] = SHOWN
    out = []
    for case in cases:
        with contextlib.redirect_stdout(io.StringIO()) as text:
            exec(program(*case), dict(scope))
        out.append(text.getvalue())
    return out


def main():
    binary = os.path.abspath(sys.argv[1])
    wanted = sys.argv[2] if len(sys.argv) > 2 else ""
    cases = [c for c in expressions() if wanted in c[0]]
    expected = reference(cases)
    setup = SETUP + f"SHOWN = {SHOWN}\n"

    def native(case):
        done = subprocess.run([binary, "--native", "-c", setup + program(*case)], capture_output=True, text=True, timeout=20, cwd=work)
        return done.returncode, done.stdout, done.stderr

    with tempfile.TemporaryDirectory() as work, concurrent.futures.ThreadPoolExecutor(6) as pool:
        ran = different = 0
        for case, want, (code, out, err) in zip(cases, expected, pool.map(native, cases)):
            if code and "PRY006" in err:
                continue
            ran += 1
            if out != want or code:
                different += 1
                print(case, "\n  CPython:", repr(want)[:200], "\n  native: ", repr(out)[:200], err[:200])
    print(f"{len(cases)} expressions, {ran} native, {different} different")
    sys.exit(different > 0)


main()

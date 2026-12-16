"""Every operator and common function on every pair of value types, natively and in CPython.

    python3 tools/matrix.py target/release/pr-ython [filter]

The expressions run in batches. One that is handed off ends its batch, which goes on behind it in
a new process, so it hides no other. An approximated error message is handed off too. Prints the
expressions with different results. JOBS is the number of batches at a time.
"""
import contextlib
import functools
import io
import multiprocessing
import os
import re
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
        done = subprocess.run([binary, "--native", "-c", source], capture_output=True, text=True, timeout=120)
        _, *finished, rest = done.stdout.split(MARK) if MARK in done.stdout else ["", ""]
        results += finished
        cases = cases[len(finished) :]
        if cases:
            handed_off = "PRY006" in done.stderr or "cannot continue natively" in done.stderr
            results.append(None if handed_off else f"{rest}{done.stderr}")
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


def batches(wanted):
    cases = [case for case in expressions() if wanted in case[0]]
    return [cases[start : start + BATCH] for start in range(0, len(cases), BATCH)]


def main():
    binary = os.path.abspath(sys.argv[1])
    wanted = sys.argv[2] if len(sys.argv) > 2 else ""
    total = ran = different = 0
    with multiprocessing.get_context("fork").Pool(int(os.environ.get("JOBS", "2"))) as pool:
        for cases, found, pairs in pool.imap(functools.partial(compare, binary), batches(wanted)):
            total += cases
            ran += found
            different += len(pairs)
            for case, want, got in pairs:
                print(case, "\n  CPython:", repr(want)[:200], "\n  native: ", repr(got)[:200])
    print(f"{total} expressions, {ran} native, {different} different")
    sys.exit(different > 0)


if __name__ == "__main__":
    main()

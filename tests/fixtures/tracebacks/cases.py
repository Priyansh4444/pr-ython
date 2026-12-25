# Uncaught exceptions in a program read from standard input, chosen by argv[1]. CPython shows
# no source lines for <stdin>, so pr-ython prints these tracebacks itself unless CPython would
# show frames of a library it writes in Python.
import sys
case = sys.argv[1]
def f(x):
    return g(x)
def g(x):
    return [1][x]
class C:
    def m(self):
        return {}['k']
    @property
    def p(self):
        return 1/0
class E(Exception):
    pass
if case == "nested": f(5)
if case == "method": C().m()
if case == "prop": C().p
if case == "lambda": (lambda: int("x"))()
if case == "genexpr": sum(1/x for x in [1, 0])
if case == "listcomp": [1/x for x in [1, 0]]
if case == "user": raise E("boom")
if case == "chain":
    try:
        {}['a']
    except KeyError as e:
        raise ValueError("bad") from e
if case == "context":
    try:
        {}['a']
    except KeyError:
        raise ValueError("bad")
if case == "classbody":
    class D:
        x = 1/0
if case == "note":
    e = ValueError("v"); e.add_note("note!"); raise e
if case == "sorted": sorted([3, 1], key=lambda v: v / 0)
if case == "map": list(map(lambda v: v[2], [[1]]))
if case == "next": next(iter([]))
if case == "open": open("/nonexistent/zz")
if case == "attr": None.foo
if case == "unpack": a, b = [1, 2, 3]
if case == "assert": assert 1 == 2, "nope"
if case == "recursion":
    def r(n): return r(n + 1)
    r(0)
if case == "dictmethod": {}.pop("x")
if case == "strfmt": "{}{}".format(1)
if case == "intconv": int("12a")
if case == "kwerr": f(y=1)
if case == "decorated":
    import functools
    def deco(fn):
        @functools.wraps(fn)
        def w(*a): return fn(*a)
        return w
    @deco
    def h(): return [][0]
    h()
if case == "json": import json; json.loads("{bad")
if case == "pathread": import pathlib; pathlib.Path("/nonexistent/q").read_text()
if case == "ospath": import os; os.path.getsize("/nonexistent/q")
if case == "genmulti": sum(1/x
    for x in [1, 0])
if case == "gennested":
    def k(v): return 1/v
    print(list(k(x) for x in [2, 0]))
if case == "reraise":
    try:
        import json; json.loads("[")
    except ValueError:
        raise RuntimeError("wrapped")
if case == "counter":
    import collections; collections.Counter(5)
if case == "sysexit": print("out"); sys.exit("bye")
if case == "printed": print("before"); [][1]
def made(n):
    for i in range(n):
        yield 1 / (n - 2 - i)
def handed(items):
    yield from items
def consume(items):
    for item in items:
        if item < 0.75:
            raise ValueError(item)
if case == "genloop": consume(x + 1 for x in made(3))
if case == "genbody": consume(handed(made(4)))
if case == "genfrom": list(handed(handed(made(3))))
if case == "genstop": sum(next(iter([])) for x in handed([1]))
if case == "gencomp": [consume([x]) for x in handed([1, 0.5])]

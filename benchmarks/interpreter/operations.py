"""User-mode CPU cycles per operation: calls, attributes, generators, slices, sets and itertools.

python3 operations.py PYTHON PR_YTHON... --cpu 11 [--only "method call"]

Needs Linux perf. Each operation runs in a loop of its own script, once with few and once with
many iterations, so that starting the interpreter cancels out. A path that contains `pr-ython`
runs with `--native`.
"""

import argparse
import os
import subprocess
import tempfile

CASES = {}


def b(name, setup, body):
    CASES[name] = setup + f"import sys\nn = int(sys.argv[1])\nfor i in range(n):\n    {body}\n"


F = "def f(a, b, c=3):\n    return a\ndef g(*args):\n    return args\ndef h(**kw):\n    return kw\ndef k(a, *args):\n    return a\ns = 'x'\nt = (s, s, s)\n"
b("empty loop", "", "pass")
b("call positional", "def f(a, b):\n    return a\ns = 'x'\n", "f(s, s)")
b("call no args", "def f():\n    return None\n", "f()")
b("call default", F, "f(s, s)")
b("call keyword", F, "f(s, b=s, c=s)")
b("call f(*args) star params", F, "g(*t)")
b("call *args params", F, "g(s, s, s)")
b("call a, *args params", F, "k(s, s, s)")
b("call f(*t) plain params", F, "f(*t)")
b("call **kwargs params", F, "h(a=s, b=s)")
b("call **d", F + "d = {'a': s, 'b': s}\n", "h(**d)")
b("wrapper *args **kwargs", F + "def w(*args, **kwargs):\n    return f(*args, **kwargs)\n", "w(s, b=s)")
b("closure call", "def mk():\n    n = 'q'\n    def inner(x):\n        return n\n    return inner\nf = mk()\ns = 'x'\n", "f(s)")
b("closure create+call", "def out(x):\n    def inner(y):\n        return x\n    return inner\ns = 'x'\n", "out(s)(s)")
b("lambda call", "f = lambda x: x\ns = 'x'\n", "f(s)")
C = """class P:
    kind = 'k'
    def __init__(self, x, y, z):
        self.x = x
        self.y = y
        self.z = z
    def get(self):
        return self.x
    def add(self, d):
        return self.x + d
    def opt(self, d, e=2):
        return self.x
    @property
    def px(self):
        return self.x
    @staticmethod
    def st(a):
        return a
    @classmethod
    def cm(cls, a):
        return a
    def __eq__(self, o):
        return self.x == o.x
    def __lt__(self, o):
        return self.x < o.x
    def __len__(self):
        return 3
class Q(P):
    def __init__(self, x, y, z, w):
        super().__init__(x, y, z)
        self.w = w
    def get(self):
        return super().get()
p = P(1, 2, 3)
p2 = P(1, 2, 3)
q = Q(1, 2, 3, 4)
m = p.get
"""
b("method call", C, "p.get()")
b("method call 1 arg", C, "p.add(1)")
b("method call default", C, "p.opt(1)")
b("method inherited", C, "q.add(1)")
b("bound method call", C, "m()")
b("property", C, "p.px")
b("staticmethod", C, "p.st(1)")
b("classmethod", C, "P.cm(1)")
b("__init__ 3 attrs", C, "P(1, 2, 3)")
b("super().__init__", C, "Q(1, 2, 3, 4)")
b("super().get()", C, "q.get()")
b("__eq__", C, "p == p2")
b("__lt__", C, "p < p2")
b("len(instance)", C, "len(p)")
b("attr read", C, "p.z")
b("class attr read", C, "p.kind")
b("attr write", C, "p.z = 5")
b("attr augassign", C, "p.z += 1")
b("dataclass create", "from dataclasses import dataclass\n@dataclass\nclass D:\n    a: int\n    b: int\n    c: int = 3\n", "D(1, 2)")
b("recursion fib(12)", "def fib(n):\n    if n < 2:\n        return s\n    fib(n - 1)\n    fib(n - 2)\n    return s\ns = 'x'\n", "fib(12)")
I = "class Card:\n    def __init__(self, v, s):\n        self.v = v\n        self.s = s\nxs = [Card(i, 'h') for i in range(4)]\nys = [1, 2, 3, 4]\ndef pred(x):\n    return x.v > 9\n"
b("any(gen 4)", I, "any(c.v > 9 for c in xs)")
b("any(gen 4 call)", I, "any(pred(c) for c in xs)")
b("all(gen 4)", I, "all(c.v < 9 for c in xs)")
b("sum(gen 4)", I, "sum(c.v for c in xs)")
b("sum(1 gen if)", I, "sum(1 for c in xs if c.s == 'h')")
b("min(gen 4)", I, "min(c.v for c in xs)")
b("max(gen key)", I, "max(xs, key=lambda c: c.v)")
b("list comp 4", I, "[c.v for c in xs]")
b("set comp 4", I, "{c.v for c in xs}")
b("list slice [:2]", I, "ys[:2]")
b("list slice [1:]", I, "ys[1:]")
b("list slice 100", "ys = list(range(200))\n", "ys[50:150]")
b("list copy ys[:]", I, "ys[:]")
b("tuple slice", "t = (1, 2, 3, 4)\n", "t[1:3]")
b("str slice", "t = 'hello world'\n", "t[2:5]")
b("set.add int", "st = set()\n", "st.add(i & 1023)")
b("set.add str", "st = set()\nw = [str(i) for i in range(64)]\n", "st.add(w[i & 63])")
b("int in set", "st = set(range(1024))\n", "(i & 2047) in st")
b("str in set", "st = {'a', 'b', 'c'}\ns = 'b'\n", "s in st")
b("tuple in set", "st = {(1, 2), (3, 4)}\n", "(1, i) in st")
b("sorted key lambda 10", "from random import Random\nys = [(i * 7 % 10, i) for i in range(10)]\n", "sorted(ys, key=lambda x: x[0])")
b("sort key attr 4", I, "sorted(xs, key=lambda c: c.v)")
b("sort instances __lt__ 4", C + "ps = [P(i * 3 % 4, 0, 0) for i in range(4)]\n", "sorted(ps)")
b("list.append", "ys = []\n", "ys.append(i)")
b("list.pop+append", "ys = [1, 2, 3]\n", "ys.append(ys.pop())")
b("len(list)", I, "len(ys)")
b("isinstance", C, "isinstance(p, P)")
b("enumerate loop 4", I, "for j, c in enumerate(ys): pass")
b("set algebra", "x = set(range(20))\ny = set(range(10, 30))\n", "x & y; x | y; x - y; x ^ y")
b("sort 1000 ints", "ys = [i * 7919 % 1009 for i in range(1000)]\n", "sorted(ys)")
b("sort 50 itemgetter", "from operator import itemgetter\nys = [{'n': i * 7 % 50} for i in range(50)]\n", "sorted(ys, key=itemgetter('n'))")
b("bytes.hex 256", "d = bytes(range(256))\n", "d.hex()")
b("list.extend display", "", "ys = [1, 2]; ys.extend([3, 4])")
b("with", "class M:\n    def __enter__(self): return self\n    def __exit__(self, *a): return False\nm = M()\n", "with m: pass")
T = "import itertools as it\nxs = range(8)\n"
b("combinations 56", T, "list(it.combinations(xs, 3))")
b("permutations 336", T, "list(it.permutations(xs, 3))")
b("product 64", T, "list(it.product(xs, xs))")
b("first permutation of 9", T, "next(it.permutations(range(9)))")
b("groupby 8", T, "for k, g in it.groupby(xs, key=lambda x: x // 3): list(g)")
b("chain 2", T, "for x in it.chain(xs, xs): pass")
b("pow modulo 2**89-1", "p = 2**89 - 1\n", "pow(3, p - 2, p)")


def cycles(command, cpu, event):
    command = ["taskset", "-c", cpu, "perf", "stat", "-x,", "-e", event, *command]
    result = subprocess.run(command, capture_output=True, text=True, check=True)
    return float(next(line for line in result.stderr.splitlines() if event in line).split(",")[0])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("interpreters", nargs="+")
    parser.add_argument("--cpu", default="0")
    parser.add_argument("--event", default="cycles:u", help="cpu_atom/cycles/u or cpu_core/cycles/u on hybrid CPUs")
    parser.add_argument("--only", nargs="*", default=[""])
    args = parser.parse_args()
    print("| Operation |", " | ".join(map(os.path.basename, args.interpreters)), "|")
    print("|---|" + "---:|" * len(args.interpreters))
    with tempfile.TemporaryDirectory() as directory:
        for name, source in CASES.items():
            if not any(part in name for part in args.only):
                continue
            path = os.path.join(directory, "case.py")
            with open(path, "w") as file:
                file.write(source)
            count = 4000 if any(part in name for part in ("fib", "1000", "permutation", "modulo")) else 60000
            costs = []
            for interpreter in args.interpreters:
                command = [interpreter, *["--native"] * ("pr-ython" in interpreter), path]
                few, many = (
                    min(cycles([*command, str(n)], args.cpu, args.event) for _ in range(3)) for n in (count, 3 * count)
                )
                costs.append(f"{(many - few) / (2 * count):,.0f}")
            print(f"| {name} |", " | ".join(costs), "|", flush=True)


if __name__ == "__main__":
    main()

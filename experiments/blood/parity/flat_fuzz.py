#!/usr/bin/env python3
"""Random functions aimed at flat.blood and vm.blood: registers, jumps, unbound names, loops, unpacking, calls.

Usage: parity/flat_fuzz.py [--calm] [SEED] [COUNT]. Many functions go in one program, each called under `try`. Compares
output and exit code with CPython. PRYBLOOD_* variables go through, so PRYBLOOD_GC_STRESS=1 works."""
import collections, os, pathlib, random, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent
run = {"__file__": str(HERE / "run.py")}
exec(compile((HERE / "run.py").read_text().replace("sys.exit(main())", ""), "run.py", "exec"), run)
calm = "--calm" in sys.argv
numbers = [int(a) for a in sys.argv[1:] if a.isdigit()]
SEED = numbers[0] if numbers else 1
COUNT = numbers[1] if len(numbers) > 1 else 200
ENV = run["ENV"] | {k: v for k, v in os.environ.items() if k.startswith("PRYBLOOD_")}
PRELUDE = '''
log = []
def t(x):
    log.append(x)
    return x
class P:
    def __init__(self, x, y=2):
        self.x = x
        self.y = y
    def add(self, o): return P(self.x + o.x, self.y + o.y)
    def get(self, k=0): return self.x if k == 0 else self.y
    def __repr__(self): return f"P({self.x!r}, {self.y!r})"
    def __bool__(self): return t(self.x != 0)
class Q(P):
    def __init__(self, x):
        self.z = x
        super().__init__(x, x)
        self.w = [x]
    def __add__(self, o): return t("add")
    def __radd__(self, o): return t("radd")
    def __iadd__(self, o):
        self.x += 1
        return self
    def __lt__(self, o): return t(True)
    def __eq__(self, o): return t(isinstance(o, Q))
class R:
    def __init__(self, x):
        if x == 3: raise ValueError(x)
        self.x = x
        if x == 4: return 5
class D(P):
    @property
    def two(self): return self.x * 2
    def __getattr__(self, n): return t(n)
class S:
    __slots__ = ("x", "y")
    def __init__(self, x): self.x = x
def one(a): return a
def two(a, b=7): return (a, b)
def many(*a, **k): return (a, sorted(k.items()))
def fact(n): return 1 if n < 2 else n * fact(n - 1)
G = 5
'''
class Gen:
    def __init__(self, seed): self.r = random.Random(seed); self.n = 0
    def name(self): return self.r.choice(["a", "b", "c", "d", "e"])
    def num(self): return self.r.choice(["0", "1", "2", "-1", "3", "7", "8", "16", "100", "32767", "32768", "-32769", "2.5", "0.0", "-0.5", "1e3", "2**40"])
    def expr(self, d=0):
        r, x = self.r, self.r.random()
        if d > 3 or x < .25: return self.name()
        if x < .38: return self.num()
        if x < .42: return r.choice(["None", "True", "False", "'s'", "''", "G", "[]", "()", "{}", "t(1)", "t(0)"])
        e = lambda: self.expr(d + 1)
        if x < .60: return f"({e()} {r.choice(['+', '+', '-', '*', '*', '/', '//', '%', '&', '|', '^', '<<', '>>', '**'])} {r.choice([e(), self.num()])})"
        if x < .68: return f"({e()} {r.choice(['<', '<=', '>', '>=', '==', '!=', 'in', 'not in'])} {r.choice([e(), self.num()])})" if r.random() < .8 else f"({self.name()} is {r.choice(['', 'not '])}None)"
        if x < .71: return f"({e()} {r.choice(['<', '<=', '=='])} {e()} {r.choice(['<', '>', '!='])} {e()})"
        if x < .77: return f"({e()} {r.choice(['and', 'or'])} {e()})"
        if x < .79: return f"(not {e()})"
        if x < .82: return f"({e()} if {e()} else {e()})"
        if x < .84: return f"({r.choice('-+~')}{e()})"
        if x < .88: return f"{self.name()}[{r.choice([self.num(), self.name(), e(), '1:', ':-1'])}]"
        if x < .91: return f"{self.name()}.{r.choice(['x', 'y', 'z', 'two', 'w', 'nope'])}"
        if x < .93: return r.choice([f"[{e()}, {e()}]", f"({e()}, {e()})", "{" + f"{r.choice(['1', chr(39) + 'k' + chr(39), self.name()])}: {e()}" + "}", f"[*{self.name()}, {e()}]"])
        if x < .97:
            v = r.choice(["i", "j", "a", "b"])
            it = r.choice(["range(3)", "range(5, 0, -2)", self.name(), "[1, 2, 3]", "'xy'", "enumerate('pq')", "range(%s)" % self.name()])
            tail = r.choice(["", "", f" if {v}", f" if {self.name()} != {v}", f" for k in range(2)", f" for {v} in [{v}, {v}]"])
            return r.choice([f"[{r.choice([v, e(), f'({v}, {self.name()})'])} for {v} in {it}{tail}]", f"[{v} for {v} in {it}{tail}]", f"sum([1 for {v} in {it}])", "{" + f"str({v}): {e()} for {v} in {it}{tail}" + "}", f"[(lambda: {v})() for {v} in {it}]", f"sorted({{1 for {v} in {it}{tail}}})"])
        return self.call(d)
    def call(self, d):
        r = self.r; e = lambda: self.expr(d + 1)
        return r.choice([f"one({e()})", f"two({e()})", f"two({e()}, {e()})", f"two({e()}, b={e()})", f"many({e()}, k={e()})", f"many(*{self.name()})", f"one({e()}, 1)", f"P({e()})", f"P({e()}, {e()})", f"Q({self.num()})", f"R({self.name()})", "R(3)", "R(4)", f"D({e()})", f"S({e()})", f"len({self.name()})", f"{self.name()}.get()", f"{self.name()}.get({e()})", f"{self.name()}.add({self.name()})", f"{self.name()}.append({e()})", f"{self.name()}.nope(1)", f"abs({e()})", f"min({e()}, {e()})", f"max({self.name()})", f"sorted({self.name()}, reverse=True)", "fact(6)", f"t({e()})", f"str({e()})", f"{self.name()}.get({e()}, {e()})"])
    def target(self):
        r = self.r; x = r.random()
        if x < .6: return self.name()
        return r.choice([f"{self.name()}[{r.choice(['0', '-1', self.name(), '1'])}]", f"{self.name()}.x", f"{self.name()}.n{r.randint(0, 2)}", f"{self.name()}, {self.name()}", f"({self.name()}, {self.name()}), {self.name()}", f"{self.name()}, *{self.name()}", f"{self.name()}[0], {self.name()}[1]", f"{self.name()}[:1]", "GG"])
    def block(self, d, loop, walrus):
        return ["    " + l for _ in range(self.r.randint(1, 3)) for l in self.stmt(d, loop, walrus)]
    def stmt(self, d, loop, walrus):
        r, x = self.r, self.r.random(); b = lambda l=loop: self.block(d + 1, l, walrus)
        if x < .08 and loop: return [r.choice(["break", "continue"])] if r.random() < .3 else [f"if {self.expr(1)}: {r.choice(['break', 'continue'])}"]
        if d > 3 or x < .30: return [f"{self.target()} = {self.expr()}"]
        if x < .36: return [f"{self.name()}, {self.name()} = {self.expr(2)}, {self.expr(2)}"]
        if x < .38: return [f"{self.name()} = {self.target()} = {self.expr(1)}"]
        if x < .50: return [f"{r.choice([self.name(), self.name(), self.name() + '[0]', self.name() + '.x', 'GG'])} {r.choice(['+', '+', '-', '*', '//', '%', '|', '/', '**'])}= {self.expr(1)}"]
        if x < .53: return [f"del {r.choice([self.name(), self.name(), self.name() + '[0]'])}"]
        if x < .55: return [f"assert {self.expr(2)}{r.choice(['', ', ' + self.expr(2)])}"]
        if x < .57: return [f"return {self.expr()}"] if r.random() < .5 else [f"if {self.expr(1)}: return {self.expr(1)}"]
        if x < .59 and walrus: return [f"{self.name()} = {self.name()} + ({self.name()} := {self.expr(2)}) + {self.name()}"]
        if x < .72: return [f"if {self.expr()}:", *b(), *(["else:", *b()] if r.random() < .5 else [f"elif {self.expr(1)}:", *b(), "else:", *b()] if r.random() < .3 else [])]
        if x < .84:
            it = r.choice(["range(4)", "range(3, -3, -2)", self.name(), "[1, 2, 3]", "[(1, 2), (3, 4)]", "'abc'", "enumerate([5, 6])", "{1, 2}", "{'k': 1}", "zip([1, 2], [3, 4])", f"range({self.name()})"])
            return [f"for {r.choice([self.name(), self.name(), self.name() + ', ' + self.name(), self.name() + '[0]', 'GG'])} in {it}:", *b(True), *(["else:", *b()] if r.random() < .3 else [])]
        if x < .88:
            self.n += 1; w = f"w{self.n}"
            return [f"{w} = 0", f"while {w} < {r.choice(['3', '4', self.name()])}{r.choice(['', ' and ' + self.expr(2)])}:", f"    {w} += 1", f"    if {w} > 5: break", *b(True), *(["else:", *b()] if r.random() < .3 else [])]
        if x < .94: return ["try:", *b(), f"except {r.choice(['Exception', 'TypeError', '(ValueError, IndexError)'])} as {r.choice(['e', 'e', 'err'])}:", "    t(type(" + "0" + ").__name__)", *b(), *(["finally:", *["    " + l for l in self.stmt(4, False, walrus)]] if r.random() < .3 else [])]
        if x < .97: self.n += 1; return [f"def f{self.n}(z=1): return ({self.name()}, z)", f"{self.name()} = f{self.n}()"]
        return [self.call(1)]
    def program(self):
        walrus = self.r.random() < .15
        out = [PRELUDE]
        for k in range(2):
            glob = ["    global GG"] if self.r.random() < .5 else ["    GG = 0"]
            out.append("\n".join([f"def fn{k}(a, b, c):", *glob, *self.block(0, False, walrus), *self.block(0, False, walrus), "    return (a, b, c, d, e)" if self.r.random() < .3 else "    return (a, b, c)"]))
            args = [self.r.choice(["1", "0", "5", "2.5", "[1, 2, 3]", "[4, [5]]", "(1, 2)", "'text'", "P(1)", "Q(2)", "D(3)", "S(1)", "{1: 2}", "{'k': [1]}", "None", "True"]) for _ in range(3)]
            out.append(f"GG = 3\nfor args in [({', '.join(args)}), (1, 2, 3), ([1, 2], 3, P(4))]:\n    try: print({k}, fn{k}(*args))\n    except Exception as ex: print({k}, '!', type(ex).__name__, ex)\n    print(log[-8:], len(log), GG if not isinstance(GG, S) else 'S')\n    log.clear()")
        # The same kind of statements in the module's own frame.
        if self.r.random() < .3: out.append("a, b, c, d, e = 1, [3, 4], P(1), 2.5, 'x'"); out += self.stmt(0, False, False); out.append("print(log[-5:])")
        return "\n".join(out) + "\n"
class Calm:
    """Programs that seldom raise, so that a wrong value comes out at the end: integers in v0..v5, lists of them in m0..m1."""
    def __init__(self, seed): self.r = random.Random(seed); self.n = 0; self.walrus = seed % 6 == 0
    def v(self): return f"v{self.r.randint(0, 5)}"
    def m(self): return f"m{self.r.randint(0, 1)}"
    def e(self, d=0):
        r, x = self.r, self.r.random(); e = lambda: self.e(d + 1)
        if d > 2 or x < .30: return self.v()
        if self.walrus and x < .36: return f"({self.v()} := {e()})"
        if x < .42: return str(r.choice([0, 1, 2, 3, -1, -7, 8, 100, 40000, -40000]))
        if x < .58: return f"({e()} {r.choice('+-&|^')} {e()})"
        if x < .68: return f"({e()} {r.choice(['%', '//', '%', '//', '& ', '*', '>>'])} {r.choice(['1', '2', '3', '7', '8', '16', '10'])})"
        if x < .70: return f"({e()} % ({e()} & 15 | 1))"
        if x < .76: return f"({e()} {r.choice(['and', 'or'])} {e()})"
        if x < .81: return f"({e()} if {self.c()} else {e()})"
        if x < .86: return f"{self.m()}[{r.choice(['0', '-1', '1', self.v() + ' % 3', e() + ' & 1'])}]"
        if x < .88: return f"len({self.m()})"
        if x < .91: return f"f{r.randint(0, 2)}({e()}, {e()})"
        if x < .94: i = r.choice(["i", "v1"]); return f"sum([{r.choice([i, f'({i} * {self.v()})', f'({i} - {e()})'])} for {i} in {r.choice([self.m(), 'range(4)'])}{r.choice(['', f' if {i} > {self.v()}', f' for j in range(2)'])}])"
        if x < .97: return f"C({e()}, {e()}).{r.choice(['get()', 'x', 'y', 'plus(C(1, 2)).x'])}"
        return f"int({self.c()})"
    def c(self, d=1):
        r, x = self.r, self.r.random()
        if x < .6: return f"{self.e(d + 1)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {self.e(d + 1)}"
        if x < .7: return f"{self.e(2)} {r.choice(['<', '<=', '>'])} {self.v()} {r.choice(['<', '<=', '!='])} {self.e(2)}"
        if x < .8: return f"not {self.v()}"
        if x < .9 and d < 3: return f"({self.c(d + 1)}) {r.choice(['and', 'or'])} ({self.c(d + 1)})"
        return self.e(2)
    def block(self, d, loop): return ["    " + l for _ in range(self.r.randint(1, 4)) for l in self.stmt(d, loop)]
    def stmt(self, d, loop):
        r, x = self.r, self.r.random(); b = lambda l=loop: self.block(d + 1, l)
        if loop and x < .07: return [f"if {self.c()}: {r.choice(['break', 'continue'])}"]
        if d > 3 or x < .36: return [f"{self.v()} = {self.e()}"]
        if x < .46: k = r.randint(2, 3); return [f"{', '.join(self.v() for _ in range(k))} = {', '.join(r.choice([self.v(), self.e(1)]) for _ in range(k))}"]
        if x < .50: return [f"{self.m()}[{r.choice(['0', '1', '-1'])}] = {self.e()}"]
        if x < .52: return ["m0[0], m0[1] = m0[1], m0[0]"]
        if x < .60: return [f"{r.choice([self.v(), self.v(), self.m() + '[0]'])} {r.choice(['+', '-', '&', '^', '|'])}= {self.e(1)}"]
        if x < .62: return [f"if len({self.m()}) < 6: {self.m()}.append({self.e()})"]
        if x < .635: return [f"del {self.v()}"]
        if x < .642: return [f"if len(m0) < 6: {self.m()} += [{self.e()}]"]
        if x < .645: return ["m1 = m0"]
        if x < .655: return ["try:", f"    {self.v()}, {self.v()}, {self.v()} = {r.choice([self.m(), 'tuple(' + self.m() + ')', '(1, 2, 3, 4)'])}", "except ValueError as e: m0[0] = len(str(e))"]
        if x < .65: return [f"{self.v()} = C({self.e()}, {self.v()}).get()"]
        if x < .67: return [f"if {self.c()}: return {self.e()}"]
        if x < .82: return [f"if {self.c()}:", *b(), *(["else:", *b()] if r.random() < .6 else [])]
        if x < .94: return [f"for {self.v()} in {r.choice(['range(3)', 'range(2, 9, 3)', 'range(4, 0, -1)', '[3, 1, 2]', self.m() + '[:3]', '(5, 6)', 'range(0)', self.m() + '[5:]', f'range({self.v()} & 3)'])}:", *b(True), *(["else:", *b()] if r.random() < .3 else [])]
        if x < .97: self.n += 1; w = f"w{self.n}"; return [f"{w} = 0", f"while {w} < 3:", f"    {w} += 1", *b(True)]
        return ["try:", *b(), "except NameError:", f"    {self.v()} = 0"]
    def program(self):
        r = self.r
        out = ["class C:\n    def __init__(self, x, y):\n        self.x = x\n        self.y = y\n    def get(self): return self.x - self.y\n    def plus(self, o):\n        if self.x > 5: return C(o.x, self.y)\n        k = self.x\n        return C(k + o.x, self.y ^ o.y)",
               "def f0(a, b):\n    if a > b: c = a - b\n    else: d = b\n    return c if a > b else d\ndef f1(a, b):\n    s = 0\n    for i in range(b & 3): s += a % 8 - i\n    return s\ndef f2(a, b): return a if b < 1 else f2(a ^ b, (b & 7) - 1)"]
        for k in range(4):
            out.append("\n".join([f"def g{k}(v0, v1, v2, m0, m1):", *["    " + l for l in (f"v{i} = {i}" for i in range(3, 6)) if r.random() < .85], *[l for _ in range(4) for l in self.block(0, False)], "    return (v0, v1, v2, v3, v4, v5, m0, m1)"]))
            # Called by compiled code, on a stack that a call before it has used.
            out.append(f"def h{k}(a, b, c, m, n):\n    f2(a & 7, 9)\n    return g{k}(a, b, c, m, n)")
            out.append(f"for args in [(1, 2, 3, [4, 5, 6], [7, 8]), (0, -9, 1000, [0, 1], [-1, -2, -3]), (-17, 6, 0, [9, 9, 9], [1, 0])]:\n    try: print({k}, h{k}(*args))\n    except (NameError, IndexError) as ex: print({k}, type(ex).__name__, ex)")
        return "\n".join(out) + "\n"
if __name__ == "__main__":
    totals = collections.Counter(); reasons = collections.Counter(); lines = 0
    i = 0
    while i < COUNT:
        SEED += 1; code = (Calm if calm else Gen)(SEED).program()
        try: want = subprocess.run([run["PYTHON"], "-I", "-W", "ignore", "-c", "import resource; resource.setrlimit(resource.RLIMIT_AS, (1 << 28, 1 << 28))\n" + code], capture_output=True, timeout=1)
        except subprocess.TimeoutExpired: totals["slow"] += 1; continue
        if b"SyntaxError" in want.stderr or b"Warning" in want.stderr or b"MemoryError" in want.stdout: totals["skipped"] += 1; continue
        i += 1
        try: got = subprocess.run([run["BLOOD"], "--native", "-c", code], capture_output=True, timeout=10, env=ENV, stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired: print("TIMEOUT", SEED); totals["timeout"] += 1; continue
        if b"not runnable natively" in got.stderr: totals["unsupported"] += 1; reasons[got.stderr.decode().split("natively: ", 1)[1].splitlines()[0]] += 1; continue
        if got.stdout == want.stdout and got.returncode == want.returncode: totals["match"] += 1; lines += want.stdout.count(b"\n"); continue
        totals["MISMATCH"] += 1
        pathlib.Path(f"/tmp/ff_{SEED}.py").write_text(code)
        a, b = want.stdout.decode().splitlines(), got.stdout.decode().splitlines()
        k = next((k for k, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
        print(f"seed {SEED} rc {want.returncode} {got.returncode}\n   want {(a[k:] + ['<end>'])[0][:200]}\n   got  {(b[k:] + ['<end>'])[0][:200]} {got.stderr[-200:]}")
    print(dict(totals), lines, "lines of output agree"); print(reasons.most_common(25))

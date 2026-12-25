#!/usr/bin/env python3
"""Random programs of statements: functions, closures, classes, loops, exceptions, unpacking, mutation.

Usage: parity/programs_fuzz.py [--rust] [SEED] [COUNT]. Compares output and exit code with CPython."""
import collections, pathlib, random, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent
run = {"__file__": str(HERE / "run.py")}
exec(compile((HERE / "run.py").read_text().replace("sys.exit(main())", ""), "run.py", "exec"), run)
numbers = [int(a) for a in sys.argv[1:] if a.isdigit()]
SEED = numbers[0] if numbers else 1
COUNT = numbers[1] if len(numbers) > 1 else 300
PRELUDE = '''
class Base:
    kind = "base"
    made = 0
    def __init__(self, v=0):
        self.v = v
        Base.made += 1
    def get(self): return self.v
    def bump(self, by=1):
        self.v += by
        return self
    def __repr__(self): return f"{type(self).__name__}({self.v!r})"
    def __eq__(self, o): return isinstance(o, Base) and self.v == o.v
    def __lt__(self, o): return repr(self.v) < repr(o.v)
class Sub(Base):
    kind = "sub"
    def get(self): return (super().get(), self.kind)
    @property
    def twice(self): return [self.v, self.v]
    @classmethod
    def make(cls, v): return cls(v)
    @staticmethod
    def add(a, b): return a + b
    def __len__(self): return 3
    def __getitem__(self, i):
        if i > 2: raise IndexError(i)
        return i * 10
    def __add__(self, o): return Sub((self.v, o))
    def __enter__(self): log.append("enter"); return self
    def __exit__(self, t, e, tb): log.append(("exit", t is None)); return t is KeyError
class Oops(ValueError): pass
log = []
def show(*a, **k): print(*a, sorted(k.items()))
def outer(n):
    total = n
    def add(k=1):
        nonlocal total
        total += k
        return total
    return add
'''
class Gen:
    def __init__(self, seed): self.r = random.Random(seed); self.loops = 0; self.names = ["a", "b", "c", "d"]; self.fn = 0; self.depth = 0
    def name(self): return self.r.choice(self.names)
    def atom(self):
        r = self.r
        return r.choice([self.name, self.name, self.name, lambda: str(r.choice([0, 1, 2, 3, -1, 7, 10, 255])), lambda: r.choice(["1.5", "0.1", "2.0"]), lambda: r.choice(["'x'", "'ab c'", "''"]),
            lambda: r.choice(["[]", "[1, 2, 3]", "[3, 1]", "(1, 2)", "{'k': 1}", "{1: [2]}", "{}", "None", "True"]), lambda: r.choice(["Base(1)", "Sub(2)", "Sub.make('q')", "outer(3)", "range(4)", "len", "Base"])])()
    def expr(self, d=0):
        r = self.r
        if d > 2 or r.random() < .3: return self.atom()
        e = lambda: self.expr(d + 1)
        return r.choice([
            lambda: f"({e()} {r.choice(['+', '-', '*', '//', '%', '==', '!=', '<', 'and', 'or', 'in', 'is not'])} {self.atom()})",
            lambda: f"({e()} if {e()} else {e()})", lambda: f"[{e()} for i in {e()} if {self.atom()}]", lambda: f"[{e()}, {e()}]", lambda: f"({e()}, {e()})", lambda: f"{{{self.atom()}: {e()}}}",
            lambda: f"{self.name()}[{self.atom()}]", lambda: f"{self.name()}[{self.atom()}:]", lambda: f"{self.name()}.{r.choice(['v', 'get()', 'bump()', 'bump(2)', 'kind', 'twice', 'append(1)', 'pop()', 'keys()', 'items()', 'upper()', 'split()', 'copy()', 'nothing', 'add(1, 2)', 'values()', 'count(1)', 'index(1)', 'sort()', 'get(1)'])}",
            lambda: f"{self.name()}({r.choice(['', '1', '2, 3', 'k=2', '*[1]'])})", lambda: f"{r.choice(['len', 'str', 'repr', 'list', 'tuple', 'sorted', 'sum', 'max', 'min', 'bool', 'int', 'type', 'any', 'all', 'dict', 'abs', 'iter', 'enumerate', 'reversed'])}({e()})",
            lambda: f"list(map(lambda q, z={self.atom()}: ({self.atom()}, q, z), {e()}))", lambda: f"list(zip({e()}, {e()}))", lambda: f"sorted({e()}, key=lambda q: {r.choice(['str(q)', '-q', 'q', 'len(q)'])}, reverse={r.choice(['True', 'False'])})",
            lambda: "f\"{" + self.name() + r.choice(["", "!r", ":>6", ":.2f", "!s:<4"]) + "}|{" + self.name() + "}\"", lambda: f"(not {e()})", lambda: f"isinstance({e()}, {r.choice(['int', 'Base', 'Sub', '(str, list)', 'dict'])})", lambda: f"({self.name()} := {e()})" if self.depth == 0 else e()])()
    def target(self):
        r = self.r
        return r.choice([self.name, self.name, self.name, lambda: f"{self.name()}, {self.name()}", lambda: f"{self.name()}[{self.atom()}]", lambda: f"{self.name()}.v", lambda: f"{self.name()}, *{self.name()}", lambda: f"({self.name()}, {self.name()}), {self.name()}", lambda: f"{self.name()}[{r.choice(['0:1', ':', '1:', '::2'])}]"])()
    def block(self, d, inloop, infn):
        out = [l for _ in range(self.r.randint(1, 3)) for l in self.statement(d, inloop, infn)]
        return ["    " + l for l in out]
    def statement(self, d, inloop, infn):
        r = self.r; x = r.random()
        if x < .28 or d > 3 and x < .8: return [f"{self.target()} = {self.expr()}"]
        if x < .36: return [f"{r.choice([self.name(), self.name() + '[0]', self.name() + '.v'])} {r.choice(['+=', '-=', '*=', '//=', '|='])} {self.expr(1)}"]
        if x < .48: return [f"print({self.expr()}, {self.name()})"]
        if x < .52: return [f"del {r.choice([self.name() + '[0]', self.name() + '.v', self.name() + '[:1]'])}"]
        if x < .56 and inloop: return [r.choice(["break", "continue"])]
        if x < .60 and infn: return [f"return {self.expr()}"]
        if x < .62: return [f"raise {r.choice(['Oops(1)', 'KeyError(2)', 'ValueError', 'StopIteration', 'TypeError(\"t\")'])}"]
        if x < .64: return [f"assert {self.expr(1)}, {self.atom()}"]
        if d > 3: return [f"log.append({self.name()})"]
        if x < .72: return [f"if {self.expr()}:", *self.block(d + 1, inloop, infn), *(["else:", *self.block(d + 1, inloop, infn)] if r.random() < .5 else [])]
        if x < .80: return [f"for {r.choice([self.name(), self.name() + ', ' + self.name()])} in {r.choice(['range(3)', 'list(' + self.name() + ')[:4]', 'enumerate([5, 6])', '[(1, 2), (3, 4)]', '(' + self.name() + ',)'])}:", *self.block(d + 1, True, infn), *(["else:", *self.block(d + 1, inloop, infn)] if r.random() < .3 else [])]
        if x < .84:
            self.loops += 1; n = f"n{self.loops}"
            return [f"{n} = 0", f"while {n} < 3:", f"    {n} += 1", *self.block(d + 1, True, infn)]
        if x < .94: return ["try:", *self.block(d + 1, inloop, infn), f"except {r.choice(['Exception', 'TypeError', 'ValueError', '(KeyError, IndexError)', 'Oops', 'AttributeError'])} as e:", "    print(type(e).__name__, e)", *self.block(d + 1, inloop, infn), *(["else:", *self.block(d + 1, inloop, infn)] if r.random() < .3 else []), *(["finally:", *["    " + l for l in self.statement(4, False, False)]] if r.random() < .3 else [])]
        if x < .97: return [f"with Sub({self.atom()}) as {self.name()}:", *self.block(d + 1, inloop, infn)]
        self.fn += 1; f = f"f{self.fn}"
        return [f"def {f}(a, b={self.atom()}, *c, d=None):", *self.block(d + 1, False, True), f"{self.name()} = {f}({self.atom()}, {self.atom()})"]
    def program(self):
        body = ["a, b, c, d = 1, [1, 2, 3], 'text', Sub(5)"]
        for _ in range(self.r.randint(1, 4)):
            body += ["try:", *["    " + l for l in self.statement(0, False, False)], "except Exception as e:", "    print('!', type(e).__name__, e)"]
            if self.r.random() < .3: body += ["def main(a, b, c, d):", *self.block(1, False, True), "try: print(main(a, b, c, d))", "except Exception as e: print('!!', type(e).__name__, e)"]
        return PRELUDE + "\n".join(body) + "\nprint(a, b, c, d, log)\n"
run["ENV"] = run["ENV"] | {k: v for k, v in __import__("os").environ.items() if k.startswith("PRYBLOOD_")}
totals = collections.Counter(); reasons = collections.Counter()
binaries = [("blood", run["BLOOD"])] + ([("rust", run["RUST"])] if "--rust" in sys.argv else [])
i = 0
while i < COUNT:
    SEED += 1; code = Gen(SEED).program()
    limit = "import resource; resource.setrlimit(resource.RLIMIT_AS, (1 << 29, 1 << 29))\n"
    try: want = subprocess.run([run["PYTHON"], "-I", "-c", code], capture_output=True, timeout=5)
    except subprocess.TimeoutExpired: continue
    if b"SyntaxError" in want.stderr or b"Warning" in want.stderr or b"MemoryError" in want.stdout: totals["skipped"] += 1; continue
    i += 1
    addresses = b" at 0x" in want.stdout
    for name, binary in binaries:
        try: got = subprocess.run([binary, "--native", "-c", code], capture_output=True, timeout=20, env=run["ENV"], stdin=subprocess.DEVNULL)
        except subprocess.TimeoutExpired: print(name, "TIMEOUT", SEED); totals[name, "timeout"] += 1; continue
        if b"not runnable natively" in got.stderr: totals[name, "unsupported"] += 1; reasons[name, got.stderr.decode().split("natively: ", 1)[1].splitlines()[0]] += 1
        elif got.stdout == want.stdout and got.returncode == want.returncode: totals[name, "match"] += 1
        else:
            totals[name, "MISMATCH"] += 1
            pathlib.Path(f"/tmp/pf_{name}_{SEED}.py").write_text(code)
            a, b = want.stdout.decode().splitlines(), got.stdout.decode().splitlines()
            k = next((k for k, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
            print(f"{name} seed {SEED} (addresses: {addresses}) rc {want.returncode} {got.returncode}\n   want {(a[k:] + ['<end>'])[0][:160]}\n   got  {(b[k:] + ['<end>'])[0][:160]} {got.stderr[:200]}")
print(dict(totals)); print(reasons.most_common(30))

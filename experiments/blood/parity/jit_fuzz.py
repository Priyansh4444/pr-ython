#!/usr/bin/env python3
"""Random loops and functions for the compiler, against CPython: jit_fuzz.py SEED COUNT.

Every loop runs often enough to be compiled. Values sit where machine code is likely to go wrong: around 2**31, 2**53
and 2**63, infinite and not a number, of a type that changes halfway, at the wrong end of a list."""
import os, pathlib, random, subprocess, sys, tempfile
HERE = pathlib.Path(__file__).resolve().parent
run = {"__file__": str(HERE / "run.py")}
exec(compile((HERE / "run.py").read_text().replace("sys.exit(main())", ""), "run.py", "exec"), run)
PYTHON, BLOOD = run["PYTHON"], os.environ.get("BLOOD_BIN") or run["BLOOD"]
ENV = run["ENV"] | {k: v for k, v in os.environ.items() if k.startswith("PRYBLOOD_")}
ENV.setdefault("PRYBLOOD_JIT", "3,check,stats")
seed, count = (int(a) for a in sys.argv[1:3])
FUNCS = 12
EDGES = ["0", "1", "-1", "2", "3", "7", "-7", "10", "63", "64", "255", "1000", "32767", "-32768", "2147483647", "-2147483648", "4294967296",
         "9007199254740992", "9007199254740993", "4611686018427387904", "9223372036854775807", "-9223372036854775807", "0.0", "-0.0", "0.5", "-2.5", "1e308", "1e-300",
         "3.0", "True", "False", "inf", "nan"]

class Gen:
    def __init__(self, r): self.r = r; self.depth = 0
    def lit(self, wild=.15):
        return self.r.choice(EDGES) if self.r.random() < wild else self.r.choice(["0", "1", "2", "3", "5", "-1", "-3", "0.5", "1.5", "100"])
    def index(self): return self.r.choice(["0", "1", "-1", "-2", "i % 3", "k % 3", "-1 - k % 3", "len(xs) - 1", "k", "i & 1"])
    def num(self, d=2):
        r = self.r; c = r.random()
        if d == 0 or c < .3: return r.choice(["a", "b", "x", "y", "i", "k", "k", self.lit()])
        if c < .42: return f"{r.choice(['xs', 'ys', 'fs'])}[{self.index()}]"
        if c < .47: return f"rows[{self.index()}][{self.index()}]"
        if c < .5: return f"len({r.choice(['xs', 'ys', 'rows'])})"
        if c < .54: return f"-{self.num(0)}" if r.random() < .7 else f"~({self.num(0)})"
        if c < .58: return f"({self.num(d - 1)} if {self.cond(d - 1)} else {self.num(d - 1)})"
        if c < .62: return f"h{r.randrange(3)}({self.num(d - 1)}, {self.num(d - 1)})"
        if c < .64: return r.choice(["G", "H"])
        op = r.choice(["+", "+", "-", "-", "*", "*", "//", "%", "/", "&", "|", "^", ">>", "<<", "**"])
        if op in ("//", "%") and r.random() < .7: return f"({self.num(d - 1)} {op} {r.choice(['2', '3', '7', '8', '10', '1000', '32767', '6', '641'])})"
        if op in (">>", "<<"): return f"({self.num(d - 1)} {op} {r.choice(['1', '3', '5', 'k % 5', '40'])})"
        if op == "**": return f"({self.num(d - 1)} ** {r.choice(['2', '0.5', '2', '1.5'])})"
        return f"({self.num(d - 1)} {op} {self.num(d - 1)})"
    def cond(self, d=1):
        r = self.r; c = r.random()
        if c < .7 or d == 0: return f"{self.num(d)} {r.choice(['<', '<=', '>', '>=', '==', '!='])} {self.num(d)}"
        if c < .76: return f"not {self.num(d)}"
        if c < .82: return r.choice(["a is None", "z is None", "z is not None", "flags[k % 3]", "xs", "a"])
        return f"({self.cond(d - 1)} {r.choice(['and', 'or'])} {self.cond(d - 1)})"
    def small(self, e): return e if self.r.random() < .15 else f"({e}) % {self.r.choice(['1009', '97', '65536', '7.5', '11'])}"
    def block(self, ind, d):
        out = []
        for _ in range(self.r.randint(1, 3)): out += self.stmt(ind, d)
        return out
    def stmt(self, ind, d):
        r = self.r; p = "    " * ind; c = r.random(); v = r.choice(["a", "b", "x", "y"])
        if c < .3: return [f"{p}{v} = {self.small(self.num())}"]
        if c < .42: return [f"{p}{v} {r.choice(['+=', '-=', '*=', '^=', '+='])} {self.num(1)}"] + ([f"{p}{v} %= 1009"] if r.random() < .6 else [])
        if c < .52: return [f"{p}{r.choice(['xs', 'ys', 'fs'])}[{self.index()}] = {self.small(self.num())}"]
        if c < .55: return [f"{p}flags[{self.index()}] = {self.cond()}"]
        if c < .58: return [p + r.choice(["xs, ys = ys, xs", "a, b = b, a", "xs = rows[k % 3]", "rows[k % 3] = ys", "ys = xs", "ys = [1, 2, 3]", "x, y = y, a", "fs = xs", "z = a", "z = None"])]
        if c < .61: return [p + r.choice(["xs.append(k)", "ys.append(0.5)", "rows.append([k, 1, 2])", "xs.reverse()", "ys.insert(0, k)"]), f"{p}if len(xs) > 9: xs.pop()", f"{p}if len(rows) > 6: rows.pop()", f"{p}if len(ys) > 9: del ys[0]"]
        if c < .64: return [f"{p}{r.choice(['G', 'H'])} = {self.small(self.num(1))}"]
        if d == 0: return [f"{p}{v} = {self.num(1)}"]
        if c < .76:
            out = [f"{p}if {self.cond()}:"] + self.block(ind + 1, d - 1)
            if r.random() < .5: out += [f"{p}else:"] + self.block(ind + 1, d - 1)
            return out
        if c < .92 and self.depth < 2:
            self.depth += 1
            head = r.choice([f"for i in range({r.choice(['3', 'k % 5', 'len(xs)', '1, 4', '0, 9, 3', '5, 0', 'k % 4, 6, 2'])}):", f"for {r.choice(['i', 'a', 'x'])} in {r.choice(['xs', 'ys', 'fs'])}:", "for xs in rows:",
                             "for i in range(3, 0, -1):", "for z in flags:"])
            out = [p + head] + self.block(ind + 1, d - 1)
            if r.random() < .25: out += [f"{p}    if {self.cond()}: {r.choice(['break', 'continue'])}"]
            if r.random() < .15: out += [f"{p}else:"] + self.block(ind + 1, 0)
            self.depth -= 1
            return out
        if c < .95: return [f"{p}if k > {r.choice(['30', '55', '200'])}: return {self.num()}"]
        return [f"{p}w = {r.choice(['0', 'i & 3'])}", f"{p}while w < 4:"] + self.block(ind + 1, 0) + [f"{p}    w += 1"]

def helper(g, k):
    r = g.r
    body = r.choice([
        "return a if a < 2 else h{k}(a % 50 - 1, b) + h{k}(a % 9 - 2, b)", "return a + b * 2", "if a < b: return a\n    return b - 1", "return {e}",
        "if a <= 0: return b\n    return h{k}(a % 30 - 1, b + 1)", "s = 0\n    for i in range(3):\n        s += a * i - b\n    return s", "return (a // 3) if b else (a % 7)",
        "if b > 1000: return None\n    return a", "if a > 40: return [a, b][{n}]\n    return a * 0.5", "return fsum2(a, b)", "G2[0] = a\n    return G2[0] + G2[1]"])
    e = r.choice(["a * b % 1009", "(a - b) / 7", "a ^ 5", "-a", "a ** 2", "not a"])
    return f"def h{k}(a, b):\n    " + body.replace("{k}", str(k)).replace("{e}", e).replace("{n}", r.choice("0012")) + "\n"

def program(s):
    r = random.Random(s); g = Gen(r)
    src = ["inf = 1e999", "nan = inf - inf", "G = 3", "H = 0.5", "G2 = [1, 2, 3]", "def fsum2(a, b):\n    return a + b"] + [helper(g, k) for k in range(3)]
    value = lambda: r.choice([lambda: str(r.randint(-9, 99)), lambda: str(r.randint(-9, 99) / 2), lambda: r.choice(EDGES[:29])])()
    for f in range(FUNCS):
        kind = r.choice([lambda: str(r.randint(-5, 50)), lambda: str(r.randint(-5, 50) + .5), value])
        row = lambda: "[" + ", ".join(kind() for _ in range(3)) + "]"
        src.append(f"def f{f}(n, a, b):\n    global G, H\n    xs, ys, fs, flags = {row()}, {row()}, {row()}, [True, False, True]\n    rows = [{row()}, {row()}, {row()}]\n    x, y, i, z = {kind()}, {kind()}, 0, None")
        g.depth = 0
        if r.random() < .75: src.append("    for k in range(n):")
        else: src.append("    k = -1\n    while k < n:\n        k += 1")
        src += g.block(2, 2) + ["    return a, b, x, y, i, z, xs, ys, fs, flags, rows, G, H"]
        for n in (4, 70, 300):
            src.append(f"try:\n    print({f}, {n}, repr(f{f}({n}, {kind()}, {kind()}))[:400])\nexcept (ArithmeticError, TypeError, ValueError, IndexError, RecursionError) as e:\n    print({f}, {n}, type(e).__name__, e)")
    if r.random() < .5:
        src += ["k = i = 0", "a, b, x, y, z = 1, 2, 3, 0.5, None", "xs, ys, fs, flags = [1, 2, 3], [4, 5, 6], [0.5, 1.5, 2.5], [True, False, True]", "rows = [[1, 2, 3], [3, 4, 5], [5, 6, 7]]", "try:", "    for k in range(80):"]
        src += [l for l in g.block(2, 1) if "return" not in l] + ["        pass", "except (ArithmeticError, TypeError, ValueError, IndexError) as e:", "    print(type(e).__name__, e)", "print(repr((k, i, a, b, x, y, z, xs, ys, fs, flags, rows))[:500])"]
    return "\n".join(src) + "\n"

if __name__ == "__main__":
    tally = {"match": 0, "unsupported": 0, "skipped": 0, "bad": 0}; compiled = runs = 0; why = {}
    with tempfile.TemporaryDirectory() as t:
        path = pathlib.Path(t) / "p.py"
        for s in range(seed, seed + count):
            path.write_text(program(s))
            try: a = subprocess.run([PYTHON, "-W", "ignore", str(path)], capture_output=True, env=ENV, timeout=20)
            except subprocess.TimeoutExpired: tally["skipped"] += 1; continue
            if a.returncode: tally["skipped"] += 1; why["cpython: " + a.stderr.decode()[-80:].strip()] = why.get("cpython: " + a.stderr.decode()[-80:].strip(), 0) + 1; continue
            try: b = subprocess.run([BLOOD, "--native", str(path)], capture_output=True, env=ENV, timeout=60)
            except subprocess.TimeoutExpired: tally["bad"] += 1; print("seed", s, "TIMEOUT", flush=True); continue
            err = b.stderr.decode()
            for l in err.splitlines():
                if l.startswith("JIT: ") and "compiled" in l: compiled += int(l.split()[1]); runs += int(l.split()[3])
            if b.returncode == 0 and b.stdout == a.stdout: tally["match"] += 1
            elif "unsupported" in err or "PRY001" in err or "natively" in err:
                tally["unsupported"] += 1; k = err.strip().splitlines()[-1][-60:]; why[k] = why.get(k, 0) + 1
            else:
                tally["bad"] += 1; x, y = a.stdout.decode().splitlines() + ["<end>"], b.stdout.decode().splitlines() + ["<end>"]
                d = next((k for k in range(min(len(x), len(y))) if x[k] != y[k]), 0)
                print("seed", s, "rc", b.returncode, "\n  want", x[d][:300], "\n  got ", y[d][:300], "\n  ", err[-200:].strip(), flush=True)
                if tally["bad"] >= 8: break
    print(tally, "compiled", compiled, "runs", runs); print(sorted(why.items(), key=lambda x: -x[1])[:6])

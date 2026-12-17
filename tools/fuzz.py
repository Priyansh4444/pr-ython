"""Generate random Python programs that stress pr-ython's fast paths, for differential testing.

    python3 tools/fuzz.py OUT_DIR [--seed S] [--count N]

Each program is deterministic and terminates. They are built to break the assumptions a
compiler or interpreter shortcut makes: loops long enough to be compiled (past the 200 and
2000 iteration thresholds), variables and list elements that change type mid-loop, lists
that are aliased, rebound, grown and shrunk while being iterated, loops over enumerate, zip, dicts
and tuples that unpack what they get, ints that overflow 64 bits, floats at nan/inf/-0.0,
non-ASCII strings, caught and uncaught exceptions, and set and dict output. `cargo test` runs a
fixed seed; pass other seeds to soak.
"""
import argparse
import random
import re
from pathlib import Path

INTS = ["0", "1", "-1", "2", "7", "-13", "255", "1000003", "2**31", "2**62", "2**63 - 1", "-2**63", "10**18", "3"]
FLOATS = ["0.0", "-0.0", "0.5", "1.5", "-2.25", "1e-300", "1e300", "3.141592653589793", "0.1", "float('inf')", "float('nan')", "1/3"]
STRS = ['"abc"', '"héllo"', '"日本語"', '"a b\\tc"', '""', '"x" * 5', '"🙂ok"', '"Zz09"']
ERRORS = "(ZeroDivisionError, IndexError, OverflowError, ValueError, TypeError, KeyError)"


class Gen:
    def __init__(self, rng):
        self.r = rng
        # Draws of its own, so that seeds keep the programs they had but for the walrus targets.
        state = rng.getstate()
        self.walrus = random.Random(rng.random())
        rng.setstate(state)
        self.lines = []
        self.depth = 0
        self.names = 0
        # A quarter of programs reach past 64-bit ints; the rest stay small so more of them run
        # entirely on the fast paths instead of handing big ints back to CPython.
        self.big = rng.random() < 0.25
        self.ints = INTS if self.big else INTS[:9]

    def emit(self, text):
        self.lines.append("    " * self.depth + text)

    def pick(self, *options):
        return self.r.choice(options)

    def int_expr(self, i="i"):
        # b and k grow past 64 bits on their own lines; reading them reduced keeps growth linear.
        atoms = ["a", "(b % 4099)", i, self.pick(*INTS[:9]), "len(L)", "(k % 65537)", "b", "k"]
        a, b = self.r.choice(atoms), self.r.choice(atoms)
        op = self.pick("+", "-", "*", "//", "%", "&", "|", "^", "<<", ">>", "max", "min", "abs")
        if op == "*" and {a, b} & {"b", "k"}:
            op = "+"
        if op in ("max", "min"):
            return f"{op}({a}, {b})"
        if op == "abs":
            return f"abs({a} - {b})"
        if op in ("<<", ">>"):
            return f"({a} {op} ({b} % 5))"
        if op in ("//", "%"):
            return f"({a} {op} ({b} or 1))"
        return f"({a} {op} {b})"

    def float_expr(self, i="i"):
        atoms = ["x", "y", f"{i} * 0.5", self.pick(*FLOATS), "a / 7", "float(b)"]
        a, b = self.r.choice(atoms), self.r.choice(atoms)
        op = self.pick("+", "-", "*", "/", "max", "min", "abs", "round")
        if op in ("max", "min"):
            return f"{op}({a}, {b})"
        if op == "abs":
            return f"abs({a})"
        if op == "round":
            return f"round({a}, 3)"
        return f"({a} {op} {b})"

    def value(self):
        kind = self.r.random()
        if kind < 0.45:
            return self.int_expr()
        if kind < 0.75:
            return self.float_expr()
        if kind < 0.85:
            return self.pick("True", "False", "i % 2 == 0", "a > b")
        if kind < 0.95:
            return self.pick(*STRS)
        return self.pick("None", "[a]", "(a, x)")

    def guarded(self, stmt, risky):
        if risky:
            self.emit("try:")
            self.emit(f"    {stmt}")
            self.emit(f"except {ERRORS} as e:")
            self.emit("    errors.append(type(e).__name__)")
        else:
            self.emit(stmt)

    def index(self):
        return self.pick("i % len(L)", "-1 - i % len(L)", "0", "-1", "len(L) - 1", "i", "a % 7")

    def statement(self, i="i"):
        r = self.r.random()
        risky = self.r.random() < 0.6
        if r < 0.14:
            self.guarded(f"a = {self.int_expr(i)} % 1000003", risky)
        elif r < 0.22:
            self.guarded(f"b {self.pick('+', '-', '^', '|')}= {self.int_expr(i)}", risky)
        elif r < 0.32:
            self.guarded(f"x {self.pick('+', '-', '*', '/')}= {self.float_expr(i)}", True)
        elif r < 0.36:
            self.guarded(f"y = {self.float_expr(i)}", risky)
        elif r < 0.48:
            op = self.pick("=", "+=", "-=", "*=")
            # Repeating a str or list element by an int grows it geometrically and can ask for
            # gigabytes; a float factor is a TypeError for sequences instead.
            value = self.float_expr() if op == "*=" else self.value()
            self.guarded(f"L[{self.index()}] {op} {value}", True)
        elif r < 0.54:
            self.guarded(f"t {self.pick('+=', '-=')} L[{self.index()}]", True)
        elif r < 0.58:
            when = self.r.choice([0, 1, 199, 200, 201, 1999, 2000, 2001, 2500])
            change = self.pick(
                "a = 1.5", "x = 7", "b = True", "L[0] = 'z'", "L[-1] = 2.5", "L = [1, 2, 3]",
                "L = M", "M = L", "L.append(x)", "L.pop()", "del L[0]", "L.clear(); L.append(1)",
                "s = 'ascii'", "s = 'ünï'", "L.extend([True, 2.0])", "k = 2**64" if self.big else "k = -k", "a = -a",
            )
            self.guarded(f"if i == {when}: {change}", True)
        elif r < 0.62:
            self.emit(f"if i % {self.r.randint(2, 50)} == 0:")
            self.depth += 1
            self.guarded(self.pick("L.append(a % 97)", "M.append(i)", "L.pop()", "L.insert(0, b % 5)"), True)
            self.depth -= 1
        elif r < 0.67:
            self.guarded(f"c = s[{self.pick('i % len(s)', '-1', 'a % 5', 'i')}]; n += ord(c)", True)
        elif r < 0.71:
            self.guarded(f"d[{self.pick('i % 7', 'a % 5', 'str(i % 3)', 'x')}] = {self.value()}", risky)
        elif r < 0.74:
            self.guarded(f"S.add({self.pick('a % 13', 'i % 8', 'b % 3', 's', 'x')})", risky)
        elif r < 0.78:
            self.guarded(f"a = f(a, {self.pick('i', 'x', 'b')}) % 1000003", True)
        elif r < 0.81 and self.depth < 3:
            self.emit("for v in L:")
            self.depth += 1
            self.guarded(f"t {self.pick('+=', '-=')} v", True)
            if self.r.random() < 0.3:
                self.guarded(self.pick("L[0] = v", "if len(L) < 50: L.append(1)", "n += 1"), True)
            self.depth -= 1
        elif r < 0.84:
            self.emit(f"if {self.pick('a > b', 'x < y', 'i % 3 == 1', 'L and L[0] == 1', 'n % 2')}:")
            self.depth += 1
            self.emit(self.pick("continue", "n += 1", "b -= 1", "x = -x"))
            self.depth -= 1
        elif r < 0.86:
            self.emit(f"if i > {self.r.randint(100, 3000)} and a % 11 == 3: break")
        elif r < 0.9:
            grow = ("k * 3", "k ** 2 % 10**40") if self.big else ("k * 3 % 1000003", "k ** 2 % 65537")
            self.guarded(f"k = {self.pick(*grow, 'k + i', 'k // 2', '-k')}", True)
        elif r < 0.93:
            self.emit(f"if i % {self.r.randint(300, 1500)} == 0: print(i, a, b, round(x, 6) if x == x else x, t)")
        else:
            self.guarded(f"t = {self.pick('t + 1', 'a', 'x', 't * 0', 'sum(L)', 'len(L)')}", True)

    def item(self):
        """What a comprehension makes of its loop variable `v`."""
        return self.pick(
            "v", "v * v", "-v", "v + a", f"v * {self.pick(*INTS[:9])}", "v * x", "v / 7", "v % 13 == a % 13",
            self.int_expr("v"), self.int_expr("v"), self.float_expr("v"), f"f({self.int_expr('v')}, k)",
            f"({self.int_expr('v')}) if {self.condition()} else v", "L[v % len(L)]", "L[v]", "1", "v ** 2", "(v - x) ** 2",
            f"{self.pick('sum', 'any', 'all', 'max')}({self.int_expr('w')} for w in range(v % 5))", "(v, a)", "str(v)",
        )

    def condition(self):
        return self.pick("v % 3 == 0", "v > a", "v < x", "a > b", "v", "v % 5 and v > 100", "v < 0", "L[0] == v")

    def comprehension(self, name):
        """A comprehension over enough items to be compiled, in a function or not, run twice."""
        size = self.r.choice([5, 9999, 10001, 12000, 30000])
        source = self.pick(
            f"list(range({size}))", f"[j * 0.5 - 100 for j in range({size})]", f"[j % 3 == 0 for j in range({size})]",
            f"range({size})", f"range({size}, -50, -{self.r.randint(1, 3)})", f"tuple(range(-9, {size}))",
        )
        self.emit(f"Z = {source}")
        if source.startswith(("list", "[")) and self.r.random() < 0.3:
            self.emit(f"Z[{self.r.choice([0, 3, size // 2, size - 1])}] = {self.pick('2.5', '7', 'True', '2**70', 'None')}")
        conditions = "".join(f" if {self.condition()}" for _ in range(self.r.choice([0, 0, 1, 1, 2])))
        item, kept = self.item(), self.walrus.random() < 0.15
        if kept:
            item = self.walrus.choice([f"(w := {item})", "(w := (w or 0) + v % 7)", "(w := v)"])
            conditions += self.walrus.choice(["", "", " if (w := v) != 3", " if w != v or v"])
        body = f"{item} for v in Z{conditions}"
        which = self.pick("[]", "[]", "sum", "sum", "min", "max", "any", "all")
        body = f"[{body}]" if which == "[]" else f"{which}({body})"
        if self.r.random() < 0.6:
            self.emit(f"def {name}(Z, a, b, k, x, y, L):")
            if kept:
                self.emit("    w = None")
                self.emit(f"    q = {body}")
                self.emit("    print(w)")
            self.emit(f"    return {'q' if kept else body}")
            body = f"{name}(Z, a, b, k, x, y, L)"
        elif kept:
            self.emit("w = None")
        self.emit("for step in range(2):")
        self.emit("    try:")
        self.emit(f"        q = {body}")
        self.emit("        print(type(q).__name__, (len(q), q[:5], q[len(q) // 2:][:3], q[-3:]) if isinstance(q, list) else q)")
        self.emit(f"    except {ERRORS} as e:")
        self.emit("        print(type(e).__name__, e)")
        self.emit(f"    {self.pick('a += 1', 'x = a', 'a = 2.5', 'L = [1, 2, 3]', 'Z = Z[:7]', 'b = -b')}")

    def column(self, size, depth=0):
        """Something a loop can go over, and a target for what it yields."""
        self.names += 1
        name = f"v{self.names}"
        kind = self.r.random()
        if kind < 0.2 and depth < 2:
            count = self.names
            source, target = self.column(size, depth + 1)
            start = self.pick("", "", ", 5", ", start=-3", ", len(Y)", ", -2**40")
            return f"enumerate({source}{start})", f"v{count}n, {self.nest(target)}"
        if kind < 0.45 and depth < 2:
            columns = [self.column(size + self.pick(0, 0, 1, -1, 700), depth + 1) for _ in range(self.pick(1, 2, 2, 3))]
            targets = ", ".join(self.nest(target) for _, target in columns)
            return f"zip({', '.join(source for source, _ in columns)})", targets + ("," if len(columns) == 1 else "")
        if kind < 0.55:
            view, target = self.pick((".items()", f"{name}k, {name}"), (".keys()", name), (".values()", name), ("", name))
            return self.pick("D", "DS") + view, target
        if kind < 0.62:
            return self.pick("P", "tuple(P)"), f"{name}a, {name}b"
        if kind < 0.75:
            step = self.pick(1, 1, -1, 3, -2, 7)
            start = self.pick(0, 5, -9, -(2**21), -(2**32))
            return f"range({start}, {start + size * step}, {step})", name
        if kind < 0.8:
            return self.pick("it", "reversed(X)", "iter(X)", "SS", "W"), name
        return self.pick("X", "X", "Y", "T", f"X[:{size}]", f"Y[{self.r.randint(0, 9)}:]", f"list(range({size}))"), name

    def nest(self, target):
        return f"({target})" if "," in target else target

    def unpacking(self, name):
        """Loops and comprehensions over enumerate, zip, dicts and tuples, in a function or not."""
        r = self.r
        size = r.choice([3, 250, 1300, 1300, 2600])
        self.emit(f"X = {self.pick('list(range(%d))', '[j * 0.5 for j in range(%d)]', '[j %% 5 for j in range(%d)]') % size}")
        self.emit(f"Y = {self.pick('list(range(%d, 0, -1))', '[j %% 3 == 0 for j in range(%d)]', '[1 / (j + 1) for j in range(%d)]') % size}")
        self.emit(f"D = {{j: {self.pick('j * 3', 'j / 4', 'str(j)', 'j % 9')} for j in range({size})}}")
        self.emit(f"DS = {{str(j): {self.pick('j', 'j * 0.25', 'None')} for j in range({size})}}")
        self.emit(f"P = [({self.pick('j', 'j * 0.5', 'str(j)')}, {size} - j) for j in range({size})]")
        self.emit("W = [str(j) for j in X]")
        self.emit("SS = 'xyz' * 600")
        for _ in range(r.choice([0, 1, 2, 3])):
            # What the first and last items do not tell: the loop has to leave compiled code here.
            odd = self.pick("None", "2.5", "True", "7", "2**70", "'s'", "(1, 2)", "(1, 2, 3)")
            place = self.pick("X[%s]", "Y[%s]", "P[%s]", "D[%s]") % r.choice([0, 1, 201, size // 2, size * 3 // 4, size - 1])
            self.guarded(f"{place} = {odd}", True)
        self.emit("T = tuple(X)")
        self.emit("def %s(X, Y, D, DS, P, W, SS, T, a, b, x):" % name)
        self.depth += 1
        self.emit(f"t, n, seen, it = 0, 0, [], iter({self.pick('X', 'Y', 'D')})")
        comprehension = r.random() < 0.35
        if comprehension:
            self.unpacked_comprehension(size)
        else:
            nested = r.random() < 0.25
            if nested:
                self.emit(f"for outer in range({self.pick(5, 60, 1200)}):")
                self.depth += 1
                size = 3
                self.emit("X, Y, P, T = X[:6], Y[:5], P[:4], T[:7]")
                self.emit("if outer == 0: D, DS = dict(list(D.items())[:4]), dict(list(DS.items())[:3])")
            self.unpacked_loop(size)
            if nested:
                self.depth -= 1
            self.emit("return " + self.pick("t, n, seen[-9:], next(it, None)", "n, t, len(X), len(D), seen[:5]"))
        self.depth -= 1
        self.emit("for step in range(3):")
        self.emit("    try:")
        self.emit(f"        print({name}(X[:], Y[:], D.copy(), DS.copy(), P[:], W, SS, T, a, b, x))")
        self.emit(f"    except {ERRORS[:-1]}, RuntimeError) as e:")
        self.emit("        print(type(e).__name__, e)")
        change = self.pick("X = X[1:]", "X[-1] = 0.25", "T = tuple(Y)", "Y = X", "D = DS", "P = P[::-1]", "a = 2", "X = []")
        self.emit(f"    {change}")
        if not comprehension and r.random() < 0.3:
            # The same at module level, where the targets are globals.
            self.emit("it, seen, n, t = iter(X), [], 0, 0")
            self.emit("try:")
            self.depth += 1
            self.unpacked_loop(1300, False)
            self.emit("print(seen[-3:], n)")
            self.depth -= 1
            self.emit(f"except {ERRORS[:-1]}, RuntimeError) as e:")
            self.emit("    print(type(e).__name__, e, n, seen[-3:])")

    def unpacked_loop(self, size, returns=True):
        r = self.r
        source, target = self.column(size)
        names = target.replace("(", " ").replace(")", " ").replace(",", " ").split()
        if len(names) > 1 and r.random() < 0.08:
            target = re.sub(rf"\b{names[1]}\b", names[0], target)
            names[1] = names[0]
        if r.random() < 0.06:
            target = self.pick("seen, " + target, "*" + target + "," * (len(names) == 1), "X[0], " + names[0])
            names = re.findall(r"v\w+", target)
        v = lambda: r.choice(names)
        self.emit(f"for {target} in {source}:")
        self.depth += 1
        for _ in range(r.randint(1, 5)):
            kind = r.random()
            if kind < 0.4:
                self.guarded(f"t {self.pick('+=', '-=', '+=')} {self.pick(v(), v() + ' * 2', v() + ' * ' + v(), '{0} * {0} * {0} % 1000003'.format(v()), 'n')}", r.random() < 0.3)
            elif kind < 0.5:
                self.emit("n += 1")
            elif kind < 0.53:
                # Past 64 bits in some iterations, which compiled code leaves to the interpreter.
                self.guarded(f"t = (t * {self.pick(1000003, 2**40)} + {v()}) % {self.pick(1000000007, 2**61 - 1)}", r.random() < 0.3)
            elif kind < 0.6:
                self.emit(f"if {v()} == {self.pick(v(), '3', '250', '1.5', 'None')}: {self.pick('n += 2', 'continue', f'seen.append({v()})', 'break')}")
            elif kind < 0.66:
                self.emit(f"if n == {r.choice([2, 400, 900])}: {self.pick('break', f'return {v()}, t, n')}" if returns else f"last = {v()}")
            elif kind < 0.74:
                self.emit(f"last = {v()}")
            elif kind < 0.8:
                self.emit(f"if n % {self.pick(100, 317)} == 1: seen.append(({v()}, {v()}))")
            elif kind < 0.88:
                at = r.choice([1, 230, 700])
                change = self.pick(
                    "X.append(3)", "X.pop()", "Y.append(1)", "X.clear()", "D[-5] = 1", "D.pop(next(iter(D)), 0)", "X = [1.5]",
                    "X[-1] = None", "X.insert(0, 9)", "D[3] = 8", "Y = X", "next(it, None)", "P.append((1, 2))", "DS['new'] = 3",
                )
                self.emit(f"if n == {at} and len(X) + len(Y) < 9000: {change}")
                self.emit("n += 1")
            elif kind < 0.94:
                self.guarded(f"X[n % 9 - 4] = {self.pick(v(), 't % 977', '2')}", True)
            else:
                self.emit(f"n = n + 1 if {v()} else n - 1")
        self.depth -= 1
        if r.random() < 0.3:
            self.emit("else:")
            self.emit(f"    n = -n")
        self.emit(f"try: seen.append(({', '.join(names)}, t))")
        self.emit("except (UnboundLocalError, NameError) as e: seen.append(str(e))")

    def unpacked_comprehension(self, size):
        r = self.r
        source, target = self.column(size)
        names = target.replace("(", " ").replace(")", " ").replace(",", " ").split()
        v = lambda: r.choice(names)
        item = lambda: self.pick(v(), v(), f"{v()} * 2", f"{v()} + a", f"{v()} * {v()}", "1.5", "x", f"{v()} == {v()}", f"str({v()})")
        condition = self.pick("", "", f" if {v()}", f" if {v()} != {self.pick(v(), '7', 'a')}", f" if {v()} > 20")
        body = self.pick(
            f"[{item()} %s]", f"[({item()}, {item()}) %s]", f"[({item()}, {item()}, {item()}) %s]", f"{{{v()}: {item()} %s}}",
            f"{{{item()}: {item()} %s}}", f"sorted({{{item()} %s}}, key=repr)", f"sum({item()} %s)", f"max({item()} %s)",
            f"any({item()} %s)", f"min({item()} %s)",
        ) % f"for {target} in {source}{condition}"
        for _ in range(r.choice([1, 1, 2])):
            self.emit(f"q = {body}")
        self.emit("q = list(q.items()) if isinstance(q, dict) else q")
        self.emit("return (len(q), q[:4], q[len(q) // 2:][:3], q[-3:]) if isinstance(q, list) else q")

    def program(self):
        r = self.r
        self.emit("errors = []")
        self.emit(f"a, b, k = {r.choice(self.ints)}, {r.choice(self.ints)}, {r.choice(self.ints)}")
        self.emit(f"x, y = {r.choice(FLOATS)}, {r.choice(FLOATS)}")
        items = ", ".join(r.choice(INTS[:9] + FLOATS[:6] + ["True", "False"]) for _ in range(r.randint(1, 8)))
        self.emit(f"L = [{items}]" if r.random() < 0.7 else f"L = list(range({r.randint(1, 20)}))")
        self.emit(f"M = {self.pick('[0] * 5', '[0.0, 1.0]', 'L', 'L[:]', '[]')}")
        self.emit(f"s = {r.choice(STRS)} or 'q'")
        self.emit("d, S, t, n = {}, set(), 0, 0")
        self.emit("def f(p, q):")
        self.emit(f"    return {self.pick('p * 2 + 1', 'p - q', 'p // 3 if p else q', 'abs(p) + int(q)', 'p if q else -p')}")
        for _ in range(r.randint(1, 3)):
            loop = r.random()
            if loop < 0.6:
                self.emit(f"for i in range({r.choice([3, 150, 210, 1500, 2100, 3000, 5000])}):")
            elif loop < 0.8:
                self.emit("i = 0")
                self.emit(f"while i < {r.choice([50, 250, 2200, 4000])}:")
                self.depth += 1
                self.emit("i += 1")
                self.depth -= 1
            else:
                self.emit("for i in L[:20] * 300:")
                self.emit("    i = i if isinstance(i, int) else 0")
            self.depth += 1
            for _ in range(r.randint(1, 7)):
                self.statement()
            self.depth -= 1
        for i in range(r.choice([0, 1, 2, 3])):
            self.comprehension(f"g{i}")
        for i in range(r.choice([0, 1, 2])):
            self.unpacking(f"u{i}")
        self.emit("print(a, b, k, t, n, len(L))")
        self.emit("print(repr(x), repr(y), x == x, x < y)")
        self.emit("print(L[:50], M[:20], s)")
        self.emit("print(sorted(d.items(), key=repr)[:30], len(d))")
        # Strings and NaNs can hash differently across CPython processes. Keep exercising
        # raw set repr where deterministic without forcing PYTHONHASHSEED (which disables
        # automatic native dispatch).
        raw_set = "print(sorted(S, key=repr) if len(S) > 1 and any(isinstance(v, str) or v != v for v in S) else S)"
        self.emit(self.pick("print(sorted(S, key=repr))", raw_set, "print(len(S), sorted(S, key=repr)[:5])"))
        self.emit("print(sorted(set(errors)), len(errors))")
        if r.random() < 0.1:
            self.emit(self.pick("print(L[10**6])", "print(1 / (a - a))", "print(int(float('nan')))", "print({}['missing'])"))
        return "\n".join(self.lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--count", type=int, default=100)
    opts = parser.parse_args()
    opts.out.mkdir(parents=True, exist_ok=True)
    for n in range(opts.count):
        rng = random.Random(opts.seed * 1_000_003 + n)
        (opts.out / f"fuzz_{opts.seed}_{n:05}.py").write_text(Gen(rng).program())


if __name__ == "__main__":
    main()

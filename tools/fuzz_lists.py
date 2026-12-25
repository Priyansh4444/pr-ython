"""Generates random functions that read and set the items of lists they are given, and calls of them from loops,
comprehensions and each other. Now and then an index is out of range, a number too big or an item of another type, so
that native code has to undo what it did and leave the call to the interpreter, or to stop with an error halfway.
"""

from fuzzing import write_programs

LISTS = ["a", "b"]
SMALL = ["i", "j", "n", "0", "1", "2", "-1", "3"]


def indent(lines):
    return ["    " + line for line in lines]


class Maker:
    """Makes functions of the parameters `a`, `b` (lists of `kind`), `g` (a list of such), `s` (a string) and `n`."""

    def __init__(self, r, kind):
        self.r, self.kind, self.made = r, kind, []
        # Something that keeps functions from being compiled, at least for now.
        self.odd = r.random() < 0.1
        # About how much work a call of each function is, how often what is made now runs in one, and the work so far.
        self.work, self.times, self.sofar, self.deepens = {}, 1, 0, False

    def index(self, of):
        r = self.r
        if r.random() < 0.8:
            return f"({r.choice(['i', 'j', 'n', 'i + 1', 'i * 3', 'j - i', 'n - 1'])}) % len({of})" if r.random() < 0.8 else f"-({r.choice(SMALL[:3])} % len({of})) - 1"
        return r.choice([*SMALL, "i + 1", "i - j", "len(a) - 1"])

    def item(self):
        r = self.r
        if r.random() < 0.2:
            row = self.index("g")
            return f"g[{row}][{self.index(f'g[{row}]')}]"
        of = r.choice(LISTS)
        return f"{of}[{self.index(of)}]"

    def number(self, deep=0):
        r = self.r
        pick = r.random()
        if pick < 0.35:
            return self.item()
        if pick < 0.55 or deep > 2:
            return r.choice(SMALL) if self.kind == "int" else r.choice([*SMALL, "0.5", "2.25"])
        if pick < 0.62:
            return r.choice(["len(a)", "len(g)", "len(s)", "len(g[0])"])
        if pick < 0.67:
            return r.choice(["sum(v * 2 for v in [1, 2])", "sum(1 for v in b if v > i)", "min(v for v in a)", "ord(s[i % len(s)])", "min(i, n)"]) if not self.odd else "max(a)"
        if pick < 0.74 and self.made:
            return self.call()
        if pick < 0.76:
            return "(1 << 62)" if self.kind == "int" else "1e300"
        op = r.choice(["+", "-", "*", "+", "-", "//", "%", "&", "^"] if self.kind == "int" else ["+", "-", "*", "/"])
        made = f"({self.number(deep + 1)} {op} {self.number(deep + 1)})"
        # Numbers may get too big, but not much more so with every call.
        return f"({made} % 1009)" if op == "*" and r.random() < 0.95 else made

    def value(self):
        """What an item can be set to."""
        if self.kind == "bool":
            return self.r.choice(["True", "False", self.test(), f"not {self.item()}", self.item()])
        value = self.number()
        if self.kind == "int":
            return value
        return self.r.choice([f"{value} * 1.0", f"({value}) / 3", f"float({value})", value])

    def test(self):
        r = self.r
        pick = r.random()
        if pick < 0.15:
            return r.choice(["a", "not b", "i", "n > 0", "s[i % len(s)] in 'aeiou'", "s[0] == s[-1]", "'a' in s"])
        if pick < 0.3:
            return f"{self.test()} {r.choice(['and', 'or'])} {self.test()}"
        return f"{self.number()} {r.choice(['<', '>', '==', '!=', '<=', '>='])} {self.number()}"

    def call(self, deeper=False):
        """A call of a function made before or, once in each and not in a loop, of the one being made."""
        r = self.r
        name = self.name if deeper else r.choice(self.made)
        if deeper and (self.deepens or self.times > 1) or not deeper and self.sofar + self.times * self.work[name] > 200:
            return "len(b)"
        if deeper:
            self.deepens = True
        else:
            self.sofar += self.times * self.work[name]
        first, second = r.choice([*LISTS, "g[0]", "g[i % len(g)]"]), r.choice(LISTS)
        return f"{name}({first}, {second}, g, s, {'n - 1' if deeper else r.choice(['n - 1', 'i % 3', '1', 'n'])})"

    def statement(self, deep):
        r = self.r
        pick = r.random()
        if pick < 0.3:
            value = self.value()
            return [f"{self.item()} = {value}" if self.kind != "int" or r.random() < 0.3 else f"{self.item()} = ({value}) % 99991"]
        if pick < 0.4 and self.kind != "bool":
            return [f"{self.item()} {r.choice(['+=', '-=', '%=', '+=' if self.kind == 'int' else '/='])} {self.number()}"]
        if pick < 0.48:
            one, other = r.choice(LISTS), r.choice(LISTS)
            i, j = r.choice(["i", "0", "-1", "j"]), r.choice(["j", "1", "i + 1", "n"])
            return [f"{one}[{i}], {other}[{j}] = {other}[{j}], {one}[{i}]"]
        if pick < 0.53:
            return [f"{self.item()} = a[{self.index('a')}] = {self.value()}"] if self.r.random() < 0.5 else [f"a[{self.index('a')}] = {r.choice(['j', 'i', 'u'] if self.kind == 'int' else ['u'])} = {self.value()}"]
        if pick < 0.6:
            return [f"j = {self.number()}" if self.kind == "int" else f"j = {r.choice(['i', 'n', 'len(a)', 'i + 2'])}"]
        if pick < 0.68:
            return [f"if n > 0: {self.call(True)}" if r.random() < 0.5 else f"if {self.test()} and n > 0: {self.call(True)}"]
        if pick < 0.74 and self.made:
            return [self.call()]
        if deep > 1:
            return [f"i = (i + 1) % 5"]
        loops = pick >= 0.85
        self.times *= 5 if loops else 1
        body = [line for _ in range(r.randrange(1, 3)) for line in self.statement(deep + 1)]
        self.times //= 5 if loops else 1
        if not loops:
            lines = [f"if {self.test()}:", *indent(body)]
            return lines + (["else:", *indent(self.statement(deep + 1))] if r.random() < 0.4 else [])
        if pick < 0.95:
            head = r.choice(["for i in range(len(a)):", "for i in range(3):", "for i, v in enumerate(a):", "for v in b:", "for c in s[:]:" if r.random() < 0.05 else "for c in s:", "for v, w in zip(a, b):", "for i in range(4, 0, -1):"])
            if r.random() < 0.2:
                body.append(r.choice([f"if {self.test()}: break", f"if {self.test()}: continue"]))
            return [head, *indent(body)]
        return ["k = 0", "while k < 4:", *indent(["k += 1", *body])]

    def function(self, name):
        r = self.r
        self.name, self.sofar, self.deepens = name, 1, False
        lines = ["i, j = n, 1"]
        for _ in range(r.randrange(2, 6)):
            lines += self.statement(0)
        end = r.random()
        if end < 0.6:
            lines.append(f"return {self.number()}")
        elif end < 0.7:
            lines += [f"if {self.test()}: return i", "return j"]
        elif end < 0.8:
            lines.append("return")
        self.work[name] = self.sofar * (4 if self.deepens else 1)
        # What returns nothing is no number for others.
        if end < 0.7:
            self.made.append(name)
        return [f"def {name}(a, b, g, s, n):", *indent(lines)]


def program(r):
    kind = r.choice(["int", "int", "int", "float", "bool"])
    maker = Maker(r, kind)
    lines = [line for name in ["f", "g1", "h", "k1"][: r.randrange(1, 5)] for line in maker.function(name)]
    if not maker.made:
        lines += maker.function("last") + ["    return n"]
        maker.made.append("last")
    make = {"int": "(i * 7 + k) % 11", "float": "(i * 7 + k) % 11 * 0.5", "bool": "(i * 7 + k) % 3 == 0"}[kind]
    odd = r.choice(["None", "'x'", "1 << 70", "(1 << 63) - 1", "2.5", "3", "True", "[1]"])
    size = r.randrange(2, 8)
    lines += [
        "def lists(k):",
        f"    return [{make} for i in range({size})], [{make} for i in range({r.choice([size, size, 3])})], [[{make} for i in range({r.randrange(2, 5)})] for k in range(k, k + 3)]",
        "def show(*things):",
        "    for thing in things:",
        "        text = repr(thing)",
        "        print(len(text), text[:200])",
        "words = ['banana', 'kayak', 'xyz', 'e', 'oo']",
    ]

    def call(of=None):
        """A call from a loop, where `x` counts."""
        name = of or r.choice(maker.made)
        args = r.choice(["a, b", "a, b", "a, a", "b, a", "g[0], a", "g[x % 3], g[1]"])
        return f"{name}({args}, g, s, {r.choice(['x % 4', '2', '1', '0', 'x % 3', 'x % 60'] if r.random() < 0.9 else ['3'])})"

    others = [name for name in ["f", "g1", "h", "k1"] if f"def {name}(a, b, g, s, n):" in lines]
    body = []
    for _ in range(r.randrange(1, 4)):
        body.append(
            r.choice(
                [
                    call(r.choice(others)),
                    f"y = {call()}",
                    f"y = {call()} + {call()}",
                    f"y += {call()} % 7",
                    f"a[x % len(a)] = {call()}",
                    f"a[x % len(a)] += {call()}",
                    f"if {call()} > {call()}: y = x",
                    f"while {call()} == 3 and x % 3: x += 1",
                    f"for z in range({call()} % 3): y = z",
                    f"for z in range({call()} % 3): y = {call()}",
                    f"for z in range(3):\n    for w in range({call()} % 3): {call()}; y += {call()} % 5",
                    f"z = 0\nwhile z < 3 and {call()} < 9: z += 1; y = {call()}",
                    f"for z in range(2):\n    if {call()} < {call()}: {call()}\n    elif {call()} % 2: y = {call()}\n    else: y -= {call()} % 3",
                    f"y = [{call()} for z in range(3)][0]",
                    f"y = sum({call()} for z in range(3))",
                    f"g[x % 3][0] = {call()}",
                    f"for z in range(2):\n    for w in range(3): d[w] += {call()} % 9 + {call()}",
                    f"for z in range(2):\n    for w in range(3):\n        if ({call()} + {call()}) % 5 in d: y += {call()} % 5",
                    f"for z in range(2):\n    for w in range(3): d[{call()} % 3] = {call()}",
                    f"for row in g: y = {r.choice(maker.made)}(row, a, g, s, 1)",
                ]
            )
        )
    body = "\n".join(body).split("\n")
    if r.random() < 0.5:
        # Not between the lines of a statement.
        starts = [at for at, line in enumerate([*body, ""]) if not line.startswith((" ", "el"))]
        body.insert(r.choice(starts), f"if x == {r.randrange(300)}: {r.choice(['a[0]', 'b[-1]', 'g[1][0]'])} = {odd}")
    if r.random() < 0.6:
        body.insert(0, f"if x % {r.choice([1, 7, 50])} == 0: a, b, g = lists(x)")
    if r.random() < 0.3:
        body.insert(0, "s = words[x % 5]")
    if r.random() < 0.3:
        body.append("if x > 100: y = 0")
    errors = "(IndexError, TypeError, ZeroDivisionError, OverflowError, ValueError, AttributeError, UnboundLocalError)"
    body = ["try:", *indent(body), f"except {errors} as error:", "    if len(bad) < 40: bad.append((x, type(error).__name__, str(error)[:60]))"]
    if kind != "float":
        body.append("if abs(y) > 1 << 80: y = 0")
    loop = ["x = y = 0", "a, b, g = lists(1)", "s = 'banana'", "d = {0: 0, 1: 0, 2: 0}", "bad = []"]
    if r.random() < 0.5:
        loop += [f"for x in range({r.choice([300, 1500])}):", *indent(body)]
    else:
        loop += ["t = 0", f"while t < {r.choice([300, 1500])}:", *indent(["t += 1", "x = t", *body])]
    loop.append("show(a, b, g, d, x, y, bad)")
    if r.random() < 0.6:
        lines += ["def run():", *indent(loop), "run()"]
    else:
        lines += loop
    if r.random() < 0.5:
        lines += [
            "a, b, g = lists(2)",
            "s, x = 'kayak', 1",
            "try:",
            f"    show([{call()} for x in range({r.choice([300, 11000])})][-20:])",
            f"except {errors} as error:",
            "    show(error)",
            "show(a, b, g)",
        ]
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    write_programs(__doc__, program)

"""Generate random Python programs around generator functions, for differential testing.

    python3 tools/fuzz_generators.py OUT_DIR [--seed S] [--count N]

The generators yield inside loops, branches, `try`, `finally` and `with`, delegate to each other, and leave
those statements by `break`, `continue`, `return`, errors and exhaustion. The programs run them to
the end, stop part of the way, interleave them, and send to, throw into and close them. Every
program is deterministic and ends. None yields after it is closed, as CPython reports that with an
address.
"""
import argparse
import random
from pathlib import Path

ERRORS = ["ValueError", "KeyError", "ZeroDivisionError", "IndexError"]
CAUGHT = ["ValueError", "KeyError", "(ValueError, KeyError)", "ZeroDivisionError", "LookupError", "Exception", "ArithmeticError"]


class Gen:
    def __init__(self, rng):
        self.r = rng
        self.lines = []
        self.depth = 0
        self.looping = 0
        self.handling = 0
        self.names = 0
        self.known = []
        self.plain = rng.random() < 0.85

    def pick(self, *options):
        return self.r.choice(options)

    def emit(self, line):
        self.lines.append("    " * self.depth + line)

    def value(self):
        return self.pick("n", "n", "i", "j", "n * 2", "(n, i)", "'x'", "None", "[n, j]", "f'{n}-{i}'", "n // (i - 2)" if self.r.random() < 0.3 else "n + i", "note(n)", "len(seen)")

    def test(self):
        return self.pick(f"n % {self.r.randint(2, 4)} == {self.r.randint(0, 2)}", f"i > {self.r.randint(0, 3)}", "i == j", f"n > {self.r.randint(1, 30)}", "j", "i % 2", "note(n) % 2", "not i")

    def source(self):
        return self.pick("range(3)", "range(n % 4)", "(1, 2, 3)", "[n, i]", "'ab'", "()", "range(2)", "{1: 2, 3: 4}", "zip('ab', (1, 2, 3))", "enumerate((5, 6))", *(f"{name}({self.pick('n', 'i', '2')})" for name in self.known))

    def yielding(self):
        if self.known and self.r.random() < 0.25:
            call = f"yield from {self.pick(*self.known)}({self.pick('n', 'i', '1')})"
            self.emit(self.pick(call, f"got = {call}", call if self.plain else f"seen.append(({call}))"))
        elif self.r.random() < 0.15:
            self.emit(f"yield from {self.pick('(n, i)', 'range(i % 3)', '()', '[j]', 'iter(seen[-2:])', '(x * 2 for x in range(n % 4))', chr(39) + 'pq' + chr(39))}")
        elif self.plain or self.r.random() < 0.6:
            self.emit(self.pick(f"yield {self.value()}", f"yield {self.value()}", f"got = yield {self.value()}", "yield"))
        else:
            self.emit(self.pick(f"got = yield {self.value()}", f"note((yield {self.value()}))", f"if (yield {self.value()}): n += 1", "yield"))

    def statement(self, deep):
        kind = self.r.random()
        if kind < 0.34:
            self.yielding()
        elif kind < 0.46 and deep < 4:
            self.emit(f"if {self.test()}:")
            self.body(deep + 1)
            if self.r.random() < 0.3:
                self.emit(f"elif {self.test()}:")
                self.body(deep + 1)
            if self.r.random() < 0.4:
                self.emit("else:")
                self.body(deep + 1)
        elif kind < 0.62 and deep < 3:
            self.loop(deep)
        elif kind < 0.76 and deep < 4:
            self.trying(deep)
        elif kind < 0.79 and deep < 4:
            self.emit(self.pick("with open(NAME) as f:", "with open(NAME) as f, open(NAME) as g:"))
            self.depth += 1
            self.emit("note(f.readline())")
            self.depth -= 1
            self.body(deep + 1)
            self.emit("note(f.closed)")
        elif kind < 0.84 and deep < 4:
            managers = [f"M({self.value()}, {self.pick(0, 0, 0, 1, 'n % 2')}){self.pick('', ' as got')}" for _ in range(self.pick(1, 1, 2))]
            self.emit(f"with {', '.join(managers)}:")
            self.body(deep + 1)
        elif kind < 0.90:
            self.emit(self.pick("n += 1", "n += i", "note(n)", "seen.append(i)", "i, j = j, i", "j = n % 3", "n -= j", "note(got)"))
        elif self.r.random() < 0.6:
            self.emit(f"if {self.test()}: {self.leave()}")
        else:
            self.emit("note('here')")

    def leave(self):
        options = [f"return {self.value()}", "return", f"raise {self.pick(*ERRORS)}(n)", "{}[n]", "1 // 0", "int('x')"]
        if self.looping:
            options += ["break", "continue"] * 4
        if self.handling:
            options += ["raise"] * 3
        return self.pick(*options)

    def loop(self, deep):
        if self.r.random() < 0.65:
            self.emit(f"for {self.pick('i', 'j', 'x')} in {self.source()}:")
            self.depth += 1
            self.emit("if type(i) is not int: i = 1")
            self.emit("if type(j) is not int: j = 2")
            self.depth -= 1
        else:
            self.names += 1
            turns = f"w{self.names}"
            self.emit(f"{turns} = 0")
            self.emit(f"while {turns} < {self.r.randint(1, 4)}:" if self.r.random() < 0.8 else "while True:")
            self.depth += 1
            self.emit(f"{turns} += 1")
            self.emit(f"if {turns} > 4: break")
            self.depth -= 1
        self.looping += 1
        self.body(deep + 1)
        self.looping -= 1
        if self.r.random() < 0.3:
            self.emit("else:")
            self.body(deep + 1)

    def trying(self, deep):
        self.emit("try:")
        self.body(deep + 1)
        final = self.r.random() < 0.3
        if not final or self.r.random() < 0.5:
            for _ in range(self.r.randint(1, 2)):
                self.emit(f"except {self.pick(*CAUGHT)}{self.pick('', ' as e')}:")
                self.handling += 1
                self.body(deep + 1)
                self.handling -= 1
            if self.r.random() < 0.3:
                self.emit("else:")
                self.body(deep + 1)
        if final:
            self.emit("finally:")
            looping, self.looping = self.looping, 0
            self.depth += 1
            self.emit(self.pick("note('finally')", "n += 1", "seen.append(n)"))
            self.depth -= 1
            self.looping = looping

    def body(self, deep):
        self.depth += 1
        for _ in range(self.r.randint(1, 3)):
            self.statement(deep)
        self.depth -= 1

    def generator(self, name):
        self.emit(f"def {name}({self.pick('n', 'n', 'n=3', 'n, *rest')}):")
        self.depth += 1
        self.emit("i = 0; j = 1; got = None")
        self.emit("if not fuel(): return 'empty'")
        self.depth -= 1
        self.body(0)
        self.depth += 1
        self.yielding()
        if self.r.random() < 0.4:
            self.emit(f"return {self.value()}")
        self.depth -= 1
        self.known.append(name)

    def consume(self):
        name, arg = self.pick(*self.known), self.r.randint(0, 6)
        call = f"{name}({arg})"
        other = f"{self.pick(*self.known)}({self.r.randint(0, 4)})"
        options = [
            [f"print(list({call}))"], [f"print(list({call}))"], [f"for x in {call}: print(x, len(seen))"],
            [f"g = {call}", "print(next(g, 'none'), next(g, 'none'))", "print(list(g), list(g), next(g, 'done'))"],
            [f"for a, b in zip({call}, {other}): print(a, b)"], [f"a, b, *c = {call}", "print(a, b, c)"],
            [f"for x in {call}:", "    print(x)", "    if x == 'x' or len(seen) > 5: break", "else: print('ran out')"],
            [f"print(sorted(map(str, {call})), {self.r.choice(['any', 'all', 'len'])}(list({other})))"],
            [f"print([y for x in {call} for y in (x, 1)][:20])"], [f"g = {call}", "while True: print(next(g))"],
            [f"print(len(tuple({call})), {{repr(x) for x in {other}}} == 0, ', '.join(map(repr, {call})))"],
        ]
        if self.r.random() < 0.4:
            options = [
                [f"g = {call}", "print(next(g))", f"print(g.send({self.pick(5, None, None, None)}), g.send(None))", "print(list(g))"],
                [f"g = {call}", "print(next(g), next(g, None))", f"print(g.throw({self.pick(*ERRORS)}('in')))", "print(list(g))"],
                [f"g = {call}", "print(next(g, None))", "print(g.close())", "print(list(g))"],
                [f"g = {call}", "next(g)", f"while True: print(g.send({self.pick('len(seen) % 3', 'None', 'None')}))"],
            ]
        return self.pick(*options)

    def program(self):
        for line in (
            "# Opened and read by the generators.", "NAME = __file__", "seen = []", "left = 60",
            "def note(x):", "    seen.append(x)", "    if len(seen) > 40: del seen[:20]", "    return len(seen)",
            "class M:", "    def __init__(self, name, quiet): self.name = name; self.quiet = quiet",
            "    def __enter__(self): print('enter', self.name); return note(1)",
            "    def __exit__(self, kind, e, tb): print('exit', self.name, kind and kind.__name__, e); return self.quiet and kind is not GeneratorExit",
            "def fuel():", "    global left", "    left -= 1", "    return left > 0",
        ):
            self.emit(line)
        for index in range(self.r.randint(2, 4)):
            self.generator(f"g{index}")
        for _ in range(8):
            self.emit("left = 60")
            self.emit("try:")
            self.depth += 1
            for line in self.consume():
                self.emit(line)
            self.depth -= 1
            self.emit("except (Exception, StopIteration) as e: print(type(e).__name__, e, type(e.__context__).__name__, type(e.__cause__).__name__)")
            self.emit("print(seen[-12:], len(seen))")
        if self.r.random() < 0.3:
            self.emit(f"for x in {self.pick(*self.known)}(7): print(x)")
        return "\n".join(self.lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--count", type=int, default=100)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for index in range(args.count):
        rng = random.Random(f"{args.seed}/{index}")
        (args.out / f"y{args.seed}_{index}.py").write_text(Gen(rng).program())


if __name__ == "__main__":
    main()

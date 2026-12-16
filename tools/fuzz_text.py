"""Generate random Python programs that go over text, for differential testing.

    python3 tools/fuzz_text.py OUT_DIR [--seed S] [--count N]

The programs are scanners: loops over strings, with variables that hold a character, the empty
string, `None` or a longer string, in functions and at module level. They are long enough to be
compiled, and leave loops by `break`, `return`, `raise`, `assert` and errors. Each program is
deterministic.
"""
import argparse
import random
from pathlib import Path

ALPHABETS = ["ab(){}", "ab1 \\n", "xyzXYZ019_ ", "aA!\\x00\\x7f", "\\\"'\\\\ab", "abé ", "0123456789"]
METHODS = ["isdigit", "isalpha", "isalnum", "isspace", "isupper", "islower", "isidentifier", "isprintable", "istitle", "isdecimal", "isascii"]
CHARACTERS = ["'a'", "'b'", "'('", "')'", "'{'", "'1'", "' '", "'\\n'", "'_'", "''", "'\\x00'", "'Z'", "'\\\\'"]


class Gen:
    def __init__(self, rng):
        self.r = rng
        self.lines = []
        self.depth = 0
        self.looping = 0

    def pick(self, *options):
        return self.r.choice(options)

    def emit(self, line):
        self.lines.append("    " * self.depth + line)

    def chars(self):
        return self.pick("c", "c", "c", "p", "q", "T[i % len(T)]", "T[-1 - i % len(T)]", "c.lower()", "c.upper()", "(p or c)", "(c if n % 2 else p)", "chr(97 + n % 26)", "SEP")

    def letters(self):
        return "".join(self.r.sample("abxyzABZ01 9_(){}", self.r.randint(0, 5)))

    def group(self):
        letters = self.letters()
        return self.pick(
            repr(letters), repr(tuple(letters)), repr(tuple(letters)), "{" + ", ".join(map(repr, letters or "a")) + "}",
            repr(list(letters)), "GROUP", "PARTS", "T", "word", "string.digits", "string.ascii_letters", "(1, 'a', '', 'bc')", "FS",
        )

    def test(self, deep=0):
        if deep < 2 and self.r.random() < 0.25:
            return f"({self.test(deep + 1)} {self.pick('and', 'or')} {self.test(deep + 1)})"
        char = self.chars()
        return self.pick(
            f"{char} == {self.pick(*CHARACTERS)}", f"{char} == {self.chars()}", f"{char} != {self.pick(*CHARACTERS)}",
            f"{char} {self.pick('<', '<=', '>', '>=')} {self.pick(*CHARACTERS)}", f"{self.pick(*CHARACTERS)} <= {char} <= {self.pick(*CHARACTERS)}",
            f"{char} {self.pick('in', 'in', 'not in')} {self.group()}", f"{char}.{self.pick(*METHODS)}()", f"{char}.{self.pick(*METHODS)}()",
            f"{self.pick('q', 'p', 'c', 'n')} is {self.pick('', 'not ')}None", f"{self.pick('not ', '')}{self.pick('p', 'q', 'c', 'word')}",
            f"n % {self.r.randint(2, 9)} == {self.r.randint(0, 3)}", f"i > {self.r.randint(0, 1500)}", f"word == {self.pick(*CHARACTERS)}", "len(word) > 3",
        )

    def number(self):
        char = self.chars()
        return self.pick("1", "i", "n", f"ord({char})", f"(ord({char}) - 48)", f"int({self.test()})", "len(T)", "len(word)", "len(out)", f"({self.test()})",
                         f"sum(1 for x in T if x == {char})" if self.r.random() < 0.2 else "2", "int(c)" if self.r.random() < 0.1 else "3")

    def statement(self, deep):
        kind = self.r.random()
        if kind < 0.22 and deep < 3:
            self.emit(f"if {self.test()}:")
            self.body(deep + 1)
            while self.r.random() < 0.4:
                self.emit(f"elif {self.test()}:")
                self.body(deep + 1)
            if self.r.random() < 0.4:
                self.emit("else:")
                self.body(deep + 1)
        elif kind < 0.42:
            self.emit(f"n {self.pick('+=', '+=', '-=')} {self.number()}")
        elif kind < 0.54:
            self.emit(f"{self.pick('p', 'p', 'q')} = {self.pick(self.chars(), self.chars(), self.pick(*CHARACTERS), 'None')}")
        elif kind < 0.62:
            self.emit(self.pick(f"word += {self.pick('c', 'p', self.pick(*CHARACTERS))}", "word = ''", "word = c", "word = word[-5:]"))
        elif kind < 0.70:
            self.emit(f"out.append({self.pick('c', 'p', 'q', 'word', 'n', '(c, i)', 'i')})")
        elif kind < 0.74:
            self.emit(f"seen[{self.pick('c', 'p', 'q')}] = seen.get({self.pick('c', 'p', 'q')}, 0) + 1")
        elif kind < 0.77:
            self.emit("n, i = i, n" if self.bounded and self.r.random() < 0.2 else "p, q = q, p")
        elif kind < 0.80 and deep < 2:
            self.emit(self.pick("for x in T[:9]:", "for x in row:", "for j, x in enumerate(row):", f"for x in {self.letters()!r}:"))
            self.depth += 1
            self.emit(self.pick("n += x == c", "n += ord(x)", "if x == c: break", "if x in GROUP: row = row[1:] + x", "p = x"))
            self.depth -= 1
        elif kind < 0.82:
            self.emit(f"print(i, {self.pick('c', 'p', 'q', 'n')}) if n % 97 == 5 else None")
        elif self.r.random() < 0.15:
            self.emit(f"if {self.test()} and i > {self.r.randint(5, 1500)}: {self.leave()}")
        else:
            self.emit(f"n ^= {self.number()}")

    def leave(self):
        if self.looping and self.returns:
            return self.pick("break", "continue", "return", f"return {self.chars()}", "return c, i, out[-3:]", "return word", "return n", "raise ValueError(c, i)",
                             "assert n < 0, (c, n)", f"return int({self.chars()})", f"return ord({self.chars()})")
        return self.pick("break", "continue", "raise ValueError(c, i)", "assert n < 0, (c, n)")

    def body(self, deep):
        self.depth += 1
        for _ in range(self.r.randint(1, 3 if deep else 5)):
            self.statement(deep)
        self.depth -= 1

    def setup(self):
        self.emit(f"n = 0; p = {self.pick(*CHARACTERS, 'None')}; q = {self.pick(*CHARACTERS, 'None')}; word = {self.pick(chr(39) * 2, chr(39) + 'a' + chr(39), chr(39) + 'start' + chr(39))}")
        self.emit(f"out = []; seen = {{}}; row = {self.letters()!r}; i = 0; c = {self.pick(*CHARACTERS)}")

    def loop(self):
        head = self.pick("for c in T:", "for c in T:", "for i, c in enumerate(T):", "for i, c in enumerate(T):", "for i in range(len(T)):", "while i < len(T):", "for c, x in zip(T, T[1:]):",
                         "for i, c in enumerate(T, 5):", "for i, (c, x) in enumerate(zip(T, U)):")
        self.emit(head)
        self.bounded = not head.startswith("while")
        self.looping += 1
        self.depth += 1
        if head.startswith("for i in"):
            self.emit("c = T[i]")
        elif head.startswith("while"):
            self.emit("c = T[i]; i += 1")
        self.depth -= 1
        self.body(0)
        self.looping -= 1
        if self.r.random() < 0.2:
            self.emit(f"else: n += {self.r.randint(1, 5)}")

    def comprehension(self):
        char = self.pick("c", "c.upper()", "c.lower()", "(c or 'z')", "(None if c == 'a' else c)", "chr(ord(c) + 1)")
        test = self.pick("", f" if c.{self.pick(*METHODS)}()", f" if c in {self.pick('GROUP', repr(self.letters()), 'PARTS', 'FS')}", f" if c != {self.pick(*CHARACTERS)}")
        plain = char if "None" not in char else "c"
        return self.pick(
            f"[{char} for c in T{test}][-9:]", f"''.join({plain} for c in T{test})[-9:]", f"sorted({{{plain} for c in T{test}}})", f"sum(1 for c in T{test})",
            f"sum({plain} == 'a' for c in T{test})", f"any({plain} == 'Z' for c in T{test})", f"all({plain} for c in T{test})", f"min([{plain} for c in T{test}], default=None)",
            f"max({plain} for c in T{test})", f"list((i, {char}) for i, c in enumerate(T){test})[-3:]", f"sorted({{{plain}: ord(c) for c in T{test}}}.items())", f"sorted({plain} for c in T{test})[:5]",
        )

    def caught(self, line):
        self.emit("try:")
        self.depth += 1
        for part in line if isinstance(line, list) else [line]:
            self.emit(part)
        self.depth -= 1
        self.emit("except (ValueError, TypeError, AssertionError, IndexError) as e: print(type(e).__name__, e)")

    def program(self):
        self.emit("import string")
        texts = []
        for name in ("T", "U"):
            alphabet = self.pick(*ALPHABETS)
            self.emit(f"{name} = ''.join(\"{alphabet}\"[(k * k + k // {self.r.randint(1, 7)}) % {self.r.randint(2, 5)}] for k in range({self.pick(40, 900, 1300, 2500)}))")
            texts.append(name)
        if self.r.random() < 0.3:
            self.emit(f"T += {self.pick(*CHARACTERS, chr(39) + 'é' + chr(39))}")
        self.emit(f"GROUP = {self.letters()!r}; PARTS = {tuple(self.letters()) + self.pick((), ('',), ('ab',))!r}; FS = frozenset({self.letters()!r}); SEP = {self.pick(*CHARACTERS)}")
        for name in ("f", "g"):
            self.emit(f"def {name}(T):")
            self.depth += 1
            self.returns = True
            self.setup()
            self.loop()
            if self.r.random() < 0.3:
                self.loop()
            self.emit("return n, p, q, word[-9:], len(out), out[-4:], sorted(seen.items(), key=repr), row, i, c")
            self.depth -= 1
        for argument in ("T", "U", "T[::-1]"):
            self.caught(f"print(f({argument}), g({argument}))")
        self.returns = False
        self.setup()
        start = len(self.lines)
        self.loop()
        loop = self.lines[start:]
        del self.lines[start:]
        self.caught(loop)
        self.emit("print(n, p, q, word[-9:], len(out), out[-4:], sorted(seen.items(), key=repr), row, i, c)")
        for _ in range(3):
            self.caught(f"print({self.comprehension()})")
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
        (args.out / f"t{args.seed}_{index}.py").write_text(Gen(rng).program())


if __name__ == "__main__":
    main()

"""Generate random Python programs around `match` statements, for differential testing.

    python3 tools/fuzz_match.py OUT_DIR [--seed S] [--count N]

Patterns are derived from the subjects and then bent, so that many almost match: every kind of
pattern nests in the others, the names they bind are printed whichever case applies, and guards,
properties and `__eq__` note when they run. Functions match in loops, bind globals and nonlocals,
and yield from inside a case. Every program is deterministic and ends.
"""
import argparse
import random
from pathlib import Path

PRELUDE = '''\
from collections import Counter, OrderedDict, defaultdict, deque
from dataclasses import dataclass, field
seen = []
def note(x, result=True):
    seen.append(x)
    return result
@dataclass
class P:
    x: object
    y: object = 0
@dataclass(order=True)
class Q(P):
    z: object = field(default=1)
    w: object = field(default=2, init=False)
class R:
    __match_args__ = ("a", "b")
    def __init__(self, a, b): self._a = a; self.b = b
    @property
    def a(self): note("a"); return self._a
    def __eq__(self, other): note("eq"); return isinstance(other, R) and self._a == other._a
    def __repr__(self): return f"R({self._a!r}, {self.b!r})"
class T(R):
    __match_args__ = ("b",)
class K:
    one = 1; text = "ab"; none = None; half = 0.5; r = R(1, 2); pair = (1, 2)
    class In: two = 2; key = "k"
'''
SCALARS = ["0", "1", "2", "-1", "3", "True", "False", "None", "'ab'", "'k'", "''", "'é'", "0.5", "-2.0", "1.0", "b'ab'", "10**20", "float('nan')"]
KEYS = ["'k'", "'ab'", "1", "2", "0.5", "None", "True", "-1"]
DOTTED = ["K.one", "K.text", "K.none", "K.half", "K.r", "K.In.two", "K.In.key", "K.pair"]
TYPES = ["int", "str", "float", "bool", "bytes", "list", "tuple", "dict", "set", "frozenset", "P", "Q", "R", "T", "object", "deque", "Counter", "Exception", "ValueError", "range", "defaultdict"]


class Gen:
    def __init__(self, rng):
        self.r = rng
        self.lines = []
        self.names = 0

    def pick(self, *options):
        return self.r.choice(options)

    def subject(self, deep=0):
        """A value as a tree: its kind and its parts."""
        kind = self.r.random()
        if deep > 2 or kind < 0.4:
            return ("scalar", self.r.choice(SCALARS))
        parts = [self.subject(deep + 1) for _ in range(self.r.choice([0, 1, 2, 2, 3, 4]))]
        if kind < 0.62:
            return (self.pick("list", "list", "tuple", "tuple", "deque"), parts)
        if kind < 0.76:
            # Dict subclasses that hold instances have no native repr.
            plain = deep == 0 and all(kind == "scalar" for kind, _ in parts)
            return (self.pick("dict", "OrderedDict") if plain else "dict", list(zip(self.r.sample(KEYS[:6], len(parts)), parts)))
        if kind < 0.94:
            return (self.pick("P", "Q", "R", "T"), (parts + [("scalar", "1"), ("scalar", "2")])[:2])
        counts = ["Counter('ab')", "defaultdict(int, {1: 2})"] if deep == 0 else []
        return ("scalar", self.pick("range(3)", "set()", "{1}", "ValueError('x')", "int", "frozenset({2})", *counts))

    def text(self, tree):
        kind, parts = tree
        if kind == "scalar":
            return parts
        if kind in ("dict", "OrderedDict"):
            inner = "{" + ", ".join(f"{key}: {self.text(value)}" for key, value in parts) + "}"
            return inner if kind == "dict" else f"OrderedDict({inner})"
        inner = ", ".join(map(self.text, parts))
        if kind == "tuple":
            return f"({inner}{',' if len(parts) == 1 else ''})"
        return f"[{inner}]" if kind == "list" else f"deque([{inner}])" if kind == "deque" else f"{kind}({inner})"

    def name(self, bound):
        free = [name for name in "abcdefgh" if name not in bound]
        if not free:
            return "_"
        bound.append(self.r.choice(free))
        return bound[-1]

    def literal(self, text):
        if text in ("float('nan')", "10**20") or not (text[0] in "-'0123456789b" or text in ("True", "False", "None")):
            return self.pick(*DOTTED)
        return text

    def pattern(self, tree, bound, deep=0):
        """A pattern that may well match `tree`, adding the names that it binds to `bound`."""
        kind, parts = tree
        roll = self.r.random()
        if roll < 0.12 and deep:
            return self.name(bound)
        if roll < 0.18 and deep:
            return "_"
        if roll < 0.24:
            inner = self.pattern(tree, bound, deep + 1)
            if inner.isidentifier() and not inner[0].isupper():
                return inner
            name = self.name(bound)
            return inner if name == "_" else f"({inner} as {name})"
        if roll < 0.34:
            return self.either(tree, bound, deep)
        if roll < 0.44:
            return self.typed(tree, bound, deep)
        if roll < 0.49:
            return self.pick(*DOTTED)
        if roll < 0.54:
            tree = self.subject(1)
            kind, parts = tree
        if kind == "scalar":
            return self.literal(parts)
        if kind in ("dict", "OrderedDict"):
            return self.mapping(parts, bound, deep)
        if kind in ("list", "tuple", "deque"):
            return self.sequence(parts, bound, deep)
        return self.shape(kind, parts, bound, deep)

    def either(self, tree, bound, deep):
        mine = []
        first = self.pattern(tree, mine, deep + 1)
        options = [first] if first != "_" and not first.isidentifier() else [self.literal("1")]
        mine = mine if options[0] == first else []
        mine = [name for name in mine if name not in bound]
        for _ in range(self.r.randint(1, 2)):
            if mine:
                options.append(self.pick("[%s]", "(%s, *_)", "[_, %s]") % ", ".join(self.r.sample(mine, len(mine))))
            else:
                options.append(self.pick(*DOTTED, "[]", "{}", "str()", "0", "'k'", "[_, *_]", "int() | float()"))
        if not self.fresh(first, bound):
            return self.literal("2")
        self.r.shuffle(options)
        bound += mine
        return f"({' | '.join(options)})"

    def fresh(self, text, bound):
        """Whether `text` binds none of the names in `bound`."""
        words = "".join(c if c.isalnum() or c in "._'=" else " " for c in text).split()
        return not any(word in bound for word in words)

    def typed(self, tree, bound, deep):
        name = tree[0] if tree[0] != "scalar" and self.r.random() < 0.5 else self.pick(*TYPES)
        if self.r.random() < 0.5:
            return f"{name}()"
        return f"{name}({self.pattern(tree, bound, deep + 1)})"

    def sequence(self, parts, bound, deep):
        items = [self.pattern(part, bound, deep + 1) for part in parts]
        if self.r.random() < 0.45:
            at = self.r.randint(0, len(items))
            until = self.r.randint(at, len(items))
            kept = " ".join(items[:at] + items[until:])
            bound[:] = [name for name in bound if not self.lost(name, items[at:until], kept)]
            items[at:until] = ["*" + self.name(bound)]
        elif self.r.random() < 0.15:
            items.append("_")
        text = ", ".join(items)
        return f"[{text}]" if self.r.random() < 0.6 else f"({text}{',' if len(items) == 1 else ''})"

    def lost(self, name, removed, kept):
        return not self.fresh(" ".join(removed), [name]) and self.fresh(kept, [name])

    def mapping(self, parts, bound, deep):
        chosen = self.r.sample(parts, self.r.randint(0, len(parts)))
        keys = [key for key, _ in chosen]
        items = [f"{key}: {self.pattern(value, bound, deep + 1)}" for key, value in chosen]
        if self.r.random() < 0.12:
            key = self.pick("'zz'", "K.In.key", "K.one", "7")
            if key not in keys:
                items.append(f"{key}: {self.name(bound)}")
        if self.r.random() < 0.35:
            rest = self.name(bound)
            items += [f"**{rest}"] if rest != "_" else []
        return "{" + ", ".join(items) + "}"

    def shape(self, kind, parts, bound, deep):
        kind = kind if self.r.random() < 0.8 else self.pick("P", "Q", "R", "T")
        names = ("a", "b") if kind in "RT" else ("x", "y")
        texts = [self.pattern(part, bound, deep + 1) for part in parts]
        mode = self.r.random()
        if mode < 0.4:
            texts = texts if kind != "T" or self.r.random() < 0.1 else texts[:1]
            return f"{kind}({', '.join(texts)})"
        keywords = [f"{name}={text}" for name, text in zip(names, texts)]
        if mode < 0.6:
            return f"{kind}({texts[0]}, {keywords[1]})"
        return f"{kind}({', '.join(self.r.sample(keywords, 2) + ([f'{self.pick(chr(122), chr(119))}=_'] if mode > 0.9 else []))})"

    def cases(self, trees, depth, outcome):
        pad = "    " * depth
        lines = []
        for index in range(self.r.randint(2, 6)):
            while True:
                bound = []
                pattern = self.pattern(self.r.choice(trees), bound)
                if pattern != "_" and not pattern.isidentifier() and not (pattern.startswith("(") and pattern.strip("()").isidentifier()):
                    break
            bare = pattern[1:-1] if pattern[0] == "(" and pattern[-1] == ")" and (" as " in pattern or "|" in pattern) else pattern
            pattern = bare if self.balanced(bare) and self.r.random() < 0.6 else pattern
            bound = [name for name in bound if not self.fresh(pattern, [name])]
            guard = ""
            if self.r.random() < 0.3:
                test = self.pick("n % 2", "n > 2", "False", "True", *(f"{name} == 1" for name in bound), *(f"type({name}) is int" for name in bound))
                guard = f" if note({index}, {test})"
            lines += [f"{pad}case {pattern}{guard}:", f"{pad}    {outcome(index, bound)}"]
        if self.r.random() < 0.6:
            lines += [f"{pad}case {self.pick('_', 'h', '(h)')}:", f"{pad}    {outcome('last', [])}"]
        return lines

    def balanced(self, text):
        depth = 0
        for char in text:
            depth += (char in "([{") - (char in ")]}")
            if depth < 0:
                return False
        return True

    def function(self, index, trees):
        result = lambda at, bound: f"out = ({at!r}, n{''.join(', ' + name for name in bound)})"
        style = self.r.random()
        head = [f"def f{index}(v, n):", "    a = b = c = d = e = f = g = h = out = None"]
        tail = ["    return out, a, b, c, d, e, f, g, h"]
        if style < 0.5:
            self.lines += [*head, "    match v:", *self.cases(trees, 2, result), *tail]
        elif style < 0.65:
            head[1:1] = ["    global a, b, c, d, e, f, g, h"]
            self.lines += [*head, "    match v:", *self.cases(trees, 2, result), *tail]
        elif style < 0.8:
            self.lines += [*head, "    def inner():", f"        nonlocal {self.pick('a', 'a, b', 'b, c, d')}, out" , "        match v, n:", *self.cases([("tuple", [tree, ("scalar", "1")]) for tree in trees], 3, result), "    inner()", *tail]
        else:
            step = lambda at, bound: f"yield {at!r}, {', '.join(bound) or 'n'}; out = {at!r}"
            self.lines += [f"def g{index}(v, n):", *head[1:], "    for n in range(2):", "        match v:", *self.cases(trees, 3, step), *tail, f"def f{index}(v, n): return list(g{index}(v, n))"]

    def program(self):
        self.lines = PRELUDE.splitlines()
        trees = [self.subject() for _ in range(14)]
        count = self.r.randint(3, 6)
        for index in range(count):
            self.function(index, self.r.sample(trees, 6))
        self.lines.append(f"values = [{', '.join(map(self.text, trees))}]")
        self.lines += [
            f"for f in ({', '.join(f'f{index}' for index in range(count))}):",
            "    for n, v in enumerate(values):",
            "        try: print(n, f(v, n))",
            "        except Exception as e: print(n, type(e).__name__, e)",
            "        if seen: print(seen); seen.clear()",
        ]
        self.lines += ["def loop(items):", "    n = total = 0", "    a = b = c = d = e = f = g = h = None", "    for v in items:", "        n += 1", "        match v:"]
        self.lines += self.cases([("scalar", text) for text in SCALARS[:14]], 3, lambda at, bound: f"total += {at if at != 'last' else 7}")
        self.lines += ["    return total, n, a, b, h", f"print(loop(values * {self.pick(1, 30, 300)}), len(seen))", f"print(loop([{', '.join(SCALARS[:14])}] * {self.pick(1, 40, 250)}), len(seen))"]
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
        (args.out / f"m{args.seed}_{index}.py").write_text(Gen(rng).program())


if __name__ == "__main__":
    main()

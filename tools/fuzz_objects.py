"""Generate random object-oriented Python programs for differential testing.

    python3 tools/fuzz_objects.py OUT_DIR [--seed S] [--count N]

Where `fuzz.py` stresses numeric loops, these programs call functions and methods of random
signatures with random arguments, many of them wrong, and mix in inheritance, `super()`,
properties, operators, attributes that hide methods, closures and short generator expressions.
Each program is deterministic, and a budget of calls ends those that recurse.
"""
import argparse
import random
from pathlib import Path

VALUES = ["0", "1", "-2", "3", "2**62", "1.5", "-0.0", "'a'", "'bc'", "''", "None", "True", "[1, 2]", "(3, 4)", "{'x': 1}", "[]"]
PARAMETERS = ["a", "b", "c", "d", "x", "y"]
CLASSES = ["A", "B", "C"]
OBJECTS = ["o1", "o2", "o3"]
ATTRIBUTES = ["a", "b", "c", "d", "prop", "k", "m1"]
DATA = ATTRIBUTES[:6]
METHODS = ["m1", "m2", "m3", "st", "cm"]
SPECIAL = ["__init__", "m1", "m2", "m3", "prop", "__eq__", "__lt__", "__len__", "__bool__", "__add__", "__radd__"]

HEADER = """
T = (1, 'a', 2.5)
L = [3, 1, 2]
KW = {'a': 1, 'b': 'q'}
BUDGET = [400]
def tick():
    BUDGET[0] -= 1
    if BUDGET[0] < 0: raise KeyError('budget')
"""
MAKE = """
class D:
    a = b = c = d = prop = k = 1
    def m1(self, *a, **k): return 1
    m2 = m3 = st = cm = m1
    def __repr__(self): return 'D'
def make(c):
    for a in ((), (1,), (1, 2), (1, 2, 3), (1, 2, 3, 4)):
        BUDGET[0] = 400
        try: return c(*a)
        except Exception as e: print(c.__name__, type(e).__name__)
    BUDGET[0] = 400
    return D()
"""


class Gen:
    def __init__(self, rng):
        self.r = rng
        self.names = []

    def pick(self, *options):
        return self.r.choice(options)

    def signature(self, first):
        """Parameters as written, and the names the body can use."""
        parts, names = [first] if first else [], []
        default = star = False
        for name in self.r.sample(PARAMETERS, self.r.randint(0, 4)):
            if not star and self.r.random() < 0.15:
                star = True
                parts.append(self.pick("*", "*args"))
            if default and not star or self.r.random() < 0.3:
                default = True
                parts.append(f"{name}={self.pick(*VALUES)}")
            else:
                parts.append(name)
            names.append(name)
        if "*args" in parts:
            names.append("args")
        if self.r.random() < 0.25:
            parts.append("**kw")
            names.append("kw")
        return ", ".join(parts), names

    def arguments(self, depth):
        parts = [self.expr(depth + 1) for _ in range(self.r.randint(0, 3))]
        if self.r.random() < 0.15:
            parts.append("*" + self.pick("T", "L", "(1, 2)", "()"))
        parts += [f"{name}={self.expr(depth + 1)}" for name in self.r.sample(PARAMETERS, self.pick(0, 0, 0, 1, 1, 2))]
        if self.r.random() < 0.12:
            parts.append("**" + self.pick("KW", "{'d': 4}", "{}"))
        return ", ".join(parts)

    def comprehension(self, depth):
        name = self.pick("p", "q", "r")
        self.names.append(name)
        other = self.pick(*self.names, "1")
        element = self.pick(self.expr(depth + 1), f"{name} < {other}", f"{name} == {other}")
        condition = f" if {self.expr(depth + 1)}" if self.r.random() < 0.4 else ""
        self.names.pop()
        source = self.pick("L", "T", "OBJS", "range(4)", "'abc'", "KW", "[]")
        if self.r.random() < 0.5:
            source = "OBJS"
            element = f"{name}.{self.pick(*DATA)}{self.pick('', ' == 1', ' is None', ' + 1')}"
        inner = f"{element} for {name} in {source}{condition}"
        consumer = self.pick("any", "all", "sum", "min", "max", "list", "tuple", "sorted")
        return f"{consumer}({inner})" if self.r.random() < 0.75 else f"[{inner}]"

    def expr(self, depth=0):
        if depth > 2 or self.r.random() < 0.25:
            return self.pick(*self.names, *VALUES[:9])
        obj = self.pick(*OBJECTS)
        kinds = {
            "attr": 20, "method": 20, "call": 9, "binary": 11, "is": 2, "logic": 4,
            "not": 4, "choice": 7, "comp": 15, "item": 5, "len": 3,
        }
        match self.r.choices([*kinds], [*kinds.values()])[0]:
            case "attr":
                return f"{obj}.{self.pick(*DATA)}"
            case "method":
                return f"{obj}.{self.pick(*METHODS)}({self.arguments(depth)})"
            case "call":
                return f"{self.pick('f1', 'f2', 'clo')}({self.arguments(depth)})"
            case "binary":
                operator = self.pick("+", "-", "*", "==", "!=", "<", ">", "<=", ">=")
                return f"({self.expr(depth + 1)} {operator} {self.expr(depth + 1)})"
            case "is":
                return f"({obj}.{self.pick(*DATA[:4])} {self.pick('is', 'is not')} {self.pick(*OBJECTS, 'None')})"
            case "logic":
                return f"({self.expr(depth + 1)} {self.pick('and', 'or')} {self.expr(depth + 1)})"
            case "not":
                return f"(not {self.expr(depth + 1)})"
            case "choice":
                return f"({self.expr(depth + 1)} if {self.expr(depth + 1)} else {self.expr(depth + 1)})"
            case "comp":
                return self.comprehension(depth)
            case "item":
                return f"{self.pick('L', 'T')}[{self.pick('0', '1', '-1', '2', '7', self.expr(depth + 1))}]"
            case _:
                return f"len({self.pick(*OBJECTS, 'L', 'T')})"

    def body(self, names, indent, name="", method=False, inherits=False):
        outer, self.names = self.names, list(names)
        lines = ["tick()"]
        for _ in range(self.r.randint(1, 3)):
            kind = self.r.random()
            if kind < 0.25 and method:
                lines.append(f"self.{self.pick(*DATA[:4])} = {self.expr(1)}")
            elif kind < 0.35 and method:
                lines.append(f"self.{self.pick(*DATA[:4])} {self.pick('+=', '-=', '*=')} {self.expr(2)}")
            elif kind < 0.5:
                lines += [f"if {self.expr(1)}:", f"    z = {self.expr(1)}", "else:", "    z = 1"]
            elif kind < 0.6:
                lines += [f"for w in {self.pick('L', 'T', 'range(3)')}:", "    z = w", f"    if {self.expr(1)}: break"]
            elif kind < 0.7 and names:
                lines.append(f"{self.pick(*names)} = {self.expr(1)}")
            elif kind < 0.78:
                lines += [f"g = lambda: ({', '.join([*names, '1'])})", "z = g()"]
            else:
                lines.append(f"z = {self.expr(1)}")
        if inherits and self.r.random() < 0.5:
            lines.append(f"return super().{name}({self.arguments(1)})")
        elif name != "__init__" and self.r.random() < 0.85:
            lines.append(f"return {self.expr() if self.r.random() < 0.6 else '(' + ', '.join([*names, '2']) + ')'}")
        self.names = outer
        return [indent + line for line in lines]

    def function(self, name, indent="", first="", **kind):
        signature, names = self.signature(first)
        return [f"{indent}def {name}({signature}):", *self.body(names, indent + "    ", name, **kind)]

    def class_(self, index):
        base = self.pick("", "", CLASSES[index - 1]) if index else ""
        indent = "    "
        lines = [f"class {CLASSES[index]}({base}):", "    a = b = c = d = prop = None", f"    k = {self.pick(*VALUES)}"]
        for name in self.r.sample(SPECIAL, self.r.randint(3, 8)):
            if name == "prop":
                lines += ["    @property", "    def prop(self):", *self.body([], indent * 2, method=True)]
            elif name == "__len__":
                lines.append(f"    def __len__(self): return {self.r.randint(0, 3)}")
            elif name == "__bool__":
                lines.append(f"    def __bool__(self): return {self.pick('True', 'False', 'self.a == 1')}")
            elif name.startswith("__") and name != "__init__":
                lines += [f"    def {name}(self, o):", *self.body(["o"], indent * 2, method=True)]
            else:
                lines += self.function(name, indent, "self", method=True, inherits=bool(base))
        for name, decorator, first in ("st", "staticmethod", ""), ("cm", "classmethod", "cls"):
            if self.r.random() < 0.5:
                lines += [f"    @{decorator}", *self.function(name, indent, first)]
        return [*lines, "    def __repr__(self): return type(self).__name__"]

    def statement(self):
        kind = self.r.random()
        if kind < 0.12:
            return f"{self.pick(*OBJECTS)}.{self.pick(*ATTRIBUTES)} = {self.expr(1)}"
        if kind < 0.17:
            value = self.pick(self.pick(*VALUES), "f1", "lambda self, *a: a")
            return f"{self.pick(*CLASSES)}.{self.pick('m1', 'a', 'k', 'm2')} = {value}"
        if kind < 0.21:
            return f"L[{self.expr(2)}] = {self.expr(2)}"
        return f"print({self.expr()})"

    def program(self):
        lines = [HEADER]
        for index in range(len(CLASSES)):
            lines += self.class_(index)
        lines += [*self.function("f1"), *self.function("f2")]
        lines += ["def mk(n):", "    def clo(x=n, *rest):", "        tick()", "        nonlocal n", "        n = x"]
        lines += ["        return n, rest", "    return clo", f"clo = mk({self.pick(*VALUES)})", MAKE]
        # The constructors may use each other's objects.
        lines += ["o1 = o2 = o3 = None", *(f"{o} = make({c})" for o, c in zip(OBJECTS, CLASSES))]
        lines.append("OBJS = [o1, o2, o3]")
        for number in range(self.r.randint(8, 16)):
            statement = self.statement()
            if "print" not in statement and self.r.random() < 0.3:
                statement = f"for _ in range({self.pick(2, 300)}): {statement}"
            lines += ["BUDGET[0] = 400", "try:", f"    {statement}"]
            lines += ["except Exception as e:", f"    print({number}, type(e).__name__)"]
        return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("out", type=Path)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--count", type=int, default=1000)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for index in range(args.count):
        program = Gen(random.Random(f"{args.seed}:{index}")).program()
        (args.out / f"o{index:05}.py").write_text(program)


if __name__ == "__main__":
    main()

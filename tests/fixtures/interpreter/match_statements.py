# `match`: every pattern, what it binds, its errors, and `match`, `case` and `type` as names.
from dataclasses import dataclass
import re

match = re.search(r"\d+", "ab12")
print(match.group())
case, type_, _ = 1, 2, 3
print(case, type_, _)

@dataclass
class P:
    x: int
    y: int = 0

class Color:
    RED = 1
    BLUE = "b"

def kind(v):
    match v:
        case None | True | False:
            return "single", v
        case Color.RED:
            return "red"
        case -1 | 2.5 | "s" "t" | b"q":
            return "literal", v
        case int(n) if n > 100:
            return "big", n
        case int() as n:
            return "int", n
        case str(s):
            return "str", s
        case []:
            return "empty"
        case [a]:
            return "one", a
        case [P(x=0), *rest]:
            return "origin first", rest
        case (a, [b, *_], *rest, z):
            return "nested", a, b, rest, z
        case [a, *mid]:
            return "seq", a, mid
        case {"k": P(a, b), **rest}:
            return "mapped", a, b, rest
        case {"k": k}:
            return "map", k
        case {}:
            return "dict", len(v)
        case P(0, y) | P(y, 0):
            return "axis", y
        case P():
            return "point", v
        case float() | set():
            return "other", v
        case _:
            return "none"

for v in [None, True, 0, 1, -1, 2.5, "st", b"q", 101, 7, "zz", [], (), [3], [P(0), 1, 2], (1, [2, 3], 4, 5, 6),
          [1, 2, 3], range(4), {"k": P(1, 2), "z": 3}, {"k": 5}, {}, {"z": 1}, P(0, 4), P(4, 0), P(3, 4), 1.25, {9}, b"zz", len]:
    print(kind(v))

x = y = None
match [1, 2, 3]:
    case [x, 5, _]:
        print("no")
    case [_, y, _] if y > 5:
        print("no")
    case _:
        print("left", x, y)

def scoped():
    global g
    n = 0
    def inner():
        nonlocal n
        match (1, 2):
            case (g_, n):
                return g_
    r = inner()
    match {"a": 7}:
        case {"a": g}:
            pass
    return r, n, [lambda: n][0]()
print(scoped(), g)

def gen(items):
    for i in items:
        match i:
            case int(q) if q % 2:
                yield "odd", q
                yield q * 2
            case [a, b]:
                for z in (a, b):
                    yield z
            case _:
                yield None
print(list(gen([1, 2, (3, 4), "x"])))

class Body:
    match 3:
        case w:
            pass
print(Body.w)
match 1, 2:
    case 1, z: print(z)
match (lambda: 4)():
    case 4: print("four")

match = {"a": 1}
match["b"] = 2
match [0] = 3
print(match)
match.update(c=1)
print(match, match == 1)
case = lambda *a: a
print(case (1, 2))
type = 3
print(type)
match (case):
    case _: print("m")
def match(*a): return a
match(1, 2)
match (1, 2)
match -1:
    case -1: print("neg")
match *[1], 2:
    case 1, 2: print("star")
match [1, 2][0]:
    case 1: print("sub")
match {"a": 1}:
    case {"a": 1 as z}: print(z)
match not 1:
    case False: print("not")
match lambda: 1:
    case f: print(f())
match 1 if 0 else 2:
    case 2: print("tern")
match (yy := 5):
    case 5: print(yy)
match "a" "b":
    case "ab": print("concat")
match ...:
    case _: print("ell")
def g():
    x = 9
    match x:
        case 1: y = 1
    return y
try: g()
except UnboundLocalError as e: print(e)
match match:
    case match: print(callable(match))

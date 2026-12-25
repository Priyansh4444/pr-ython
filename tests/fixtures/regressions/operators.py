# Counter multiset arithmetic and operator error messages, checked against CPython.
from collections import Counter, OrderedDict, defaultdict

state = 12345


def draw(n):
    global state
    state = (state * 1103515245 + 12345) % 2147483648
    return state % n


def counter():
    c = Counter()
    for _ in range(draw(6)):
        c["abcdef"[draw(6)]] = draw(7) - 3
    return c


for _ in range(300):
    p, q = counter(), counter()
    print(p + q, p - q, p | q, p & q, +p, -p)
    print(p == q, p != q, p <= q, p < q, p >= q, p > q)
    for op in ("+=", "-=", "|=", "&="):
        x = Counter(p)
        if op == "+=":
            x += q
        elif op == "-=":
            x -= q
        elif op == "|=":
            x |= q
        else:
            x &= q
        print(op, x, list(x.items()))

print(Counter("a") == Counter({"a": 1, "b": 0}), Counter("a") < Counter("ab"))
print(Counter("ab") + Counter("ab"), Counter("ab") | Counter("a"), -Counter("ab"))
print(type(Counter("ab") | Counter("a")).__name__)

# dict | keeps the left operand's kind, unless it is a plain dict.
d = defaultdict(int, {1: 2})
o = OrderedDict({3: 4})
for result in ({0: 1} | d, d | {0: 1}, {0: 1} | o, o | {0: 1}, d | o, o | d):
    print(type(result).__name__, dict(result))
print(repr({0: 1} | o), repr(o | {0: 1}))


def message(source):
    try:
        run(source)
    except TypeError as error:
        return f"TypeError: {error}"
    return "ok"


def run(source):
    a, op, b = source
    if op == "+":
        return a + b
    if op == "*":
        return a * b
    if op == "in":
        return a in b
    if op == "+=":
        a += b
    elif op == "*=":
        a *= b
    elif op == "-=":
        a -= b
    elif op == "**=":
        a **= b
    return a


cases = [
    (b"a", "+", 1), (b"a", "+", "a"), (b"a", "+", [1]), (b"a", "+=", None),
    (2.5, "in", b"a"), ("a", "in", b"a"), (None, "in", b"a"), (True, "in", b"a"), (97, "in", b"a"),
    (True, "*", b"a"), (b"a", "*", True), (2.5, "*", "ab"), ("ab", "*", 2.5), ([1], "*", None),
    (None, "*", (1,)), (None, "*=", (1,)), (1.5, "*=", "a"),
    (1, "+=", "a"), ([1], "-=", [1]), (1, "**=", "a"), (None, "+=", None),
    (d, "+", d),
]
for case in cases:
    print(repr(case[0]), case[1], repr(case[2]), "->", message(case))


class Twice:
    def __rmul__(self, other):
        return f"rmul {other!r}"

    def __radd__(self, other):
        return f"radd {other!r}"


print("ab" * Twice(), [1] * Twice(), b"x" * Twice(), b"x" + Twice(), "a" + Twice())
print("a" % [1], "a" % range(2), "a" % b"z", "%s" % b"z", "%s" % [1, 2])


class Joined:
    def __rtruediv__(self, other):
        return f"rtruediv {other}"


from pathlib import Path

print([1] + Twice(), (1,) + Twice(), Path("a") / Joined())


class Loose:
    def __eq__(self, other):
        return f"eq {other!r}"

    def __lt__(self, other):
        return ""

    def __gt__(self, other):
        return [other]

    def __radd__(self, other):
        return f"radd {other!r}"

    def __rmul__(self, other):
        return f"rmul {other!r}"


class Plain:
    pass


u = Loose()
print(1 == u, u == "a", 2 < u, u < 2, 1 < 2 < u, u > 0, 0 < u < 5, [1] == [u])
x = [1]
x += u
y = [2]
y *= u
print(x, y, 1.0 in range(2), 2.5 in range(3), "a" in range(2))
for case in [("a", "+", Plain()), (b"a", "+", Plain()), ([1], "*", Plain()), (Plain(), "*", (1,))]:
    print(case[1], message(case))

# A count beyond 64 bits is an integer too, but no size.
for repeat in (
    lambda: "a" * 2**70, lambda: 2**70 * [1], lambda: (1,) * -(2**70), lambda: b"x" * 2**70, lambda: "" * 2**64,
):
    try:
        print(repeat())
    except OverflowError as error:
        print(type(error).__name__, error)
text = "ab"
try:
    text *= 2**70
except OverflowError as error:
    print(error, text)
items = [1]
try:
    items *= 2**70
except OverflowError as error:
    print(error, items)

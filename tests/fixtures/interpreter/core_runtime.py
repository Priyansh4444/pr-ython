"""Interpreter dispatch: operators, methods, recursion, containers, and the cases those must keep."""

# Mixed arithmetic, items, and attributes that peek can now see.
print(3 + 2.5, 2.5 + 3, True + 1.5, 4 * 0.5, 1.5 - True)
xs = [10, 20, 30, 40]
print(xs[1] + xs[2], xs[0] + 1.5, (xs[1] + xs[2]) * 2)
print(xs[1] < xs[2], xs[3] == 40)

class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y

    def total(self):
        return self.x + self.y

    def shift(self, dx, dy=1):
        return Point(self.x + dx, self.y + dy)

    @property
    def pair(self):
        return (self.x, self.y)

p = Point(3, 4)
print(p.x + p.y, p.total(), p.shift(1).pair, p.shift(1, 2).pair)
print(p.pair[0] + p.pair[1])

# User operators, reflected methods, and comparisons.
class V:
    def __init__(self, x):
        self.x = x

    def __add__(self, other):
        if isinstance(other, V):
            return V(self.x + other.x)
        return V(self.x + other)

    def __radd__(self, other):
        return V(other + self.x)

    def __eq__(self, other):
        return isinstance(other, V) and self.x == other.x

    def __lt__(self, other):
        return self.x < other.x

    def __mul__(self, n):
        return V(self.x * n)

print((V(2) + V(3)).x, (V(2) + 5).x, (5 + V(2)).x, (V(4) * 3).x)
print(V(1) == V(1), V(1) == V(2), V(1) < V(2), V(2) < V(1))
print(V(1) != V(2), not (V(1) == 1))

class Sub(V):
    def __add__(self, other):
        return V(100 + other.x)

print((V(1) + Sub(2)).x, (Sub(1) + V(2)).x)

# Recursion with if/return bodies, nested calls, and defaults.
def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)

def rec_one(n):
    if n < 1:
        return 1
    return rec_one(n - 1)

def choose(n):
    if n < 2:
        return n
    else:
        return n + choose(n - 1)

print(fib(8), rec_one(6), choose(5))

def outer(n):
    def inner(k):
        return k + n
    if n < 1:
        return inner(1)
    return inner(outer(n - 1))

print(outer(4))

# append/pop on names, including an argument that mutates the same list.
ys = []
ys.append(1)
ys.append(ys[0] + 1)
print(ys, ys.pop(), ys)
from collections import deque
dq = deque([1])
dq.append(2)
dq.appendleft(0)
print(list(dq), dq.pop(), dq.popleft(), list(dq))
d = {"a": 1, "b": 2}
print(d.popitem(), d.popitem(), d)

# Dict loops, including items unpacking and mutation errors.
plain = {i: i * 2 for i in range(6)}
keys = []
vals = 0
for k in plain:
    keys.append(k)
for v in plain.values():
    vals += v
pairs = 0
for k, v in plain.items():
    pairs += k + v
print(keys, vals, pairs, list(plain.keys()), list(plain.items())[:2])

changed = {"a": 1, "b": 2, "c": 3}
try:
    for k in changed:
        if k == "a":
            changed["d"] = 4
except RuntimeError as err:
    print(type(err).__name__, err)

removed = {1: 1, 2: 2, 3: 3}
seen = []
try:
    for k in list(removed):
        seen.append(k)
        if k == 1:
            del removed[2]
except RuntimeError as err:
    print("removed", type(err).__name__)
print(seen, sorted(removed))

# Mutation during list iteration and aliasing.
items = [1, 2, 3]
copied = items
copied.append(4)
print(items, items is copied)
walked = []
for x in items:
    walked.append(x)
    if x == 2:
        items.append(5)
print(walked, items)

alias = [0]
same = alias
same[0] = 9
print(alias, same)

# Exceptions from operators, calls, and properties.
class Boom:
    @property
    def bad(self):
        raise ValueError("prop")

    def __add__(self, other):
        raise TypeError("no add")

try:
    Boom().bad
except ValueError as err:
    print(type(err).__name__, err)
try:
    Boom() + 1
except TypeError as err:
    print(type(err).__name__, err)
try:
    1 / 0
except ZeroDivisionError as err:
    print(type(err).__name__)
try:
    xs[99]
except IndexError as err:
    print(type(err).__name__)
try:
    {}["missing"]
except KeyError as err:
    print(type(err).__name__, err)

def depth(n):
    if n == 0:
        raise RuntimeError("bottom")
    return depth(n - 1)

try:
    depth(4)
except RuntimeError as err:
    print(type(err).__name__, err)

# Unicode: indexing, methods, iteration, and mixed text.
text = "Aé東京🙂"
print(len(text), text[1], text[-1], text[1:4])
print(text.lower(), "é" in text, list(text))
print("ß".upper(), "İ".lower())
wide = "café"
print(wide + "!", wide.split("f"), ",".join([wide, "tea"]))
print(ord("🙂"), chr(0x1F642), "🙂".encode("utf-8"))

# Large integers, overflow to bigint, and mixed comparison with floats.
big = 2**63
print(big, big + 1, big * 2, -big, big - 1)
print((2**63 - 1) + 1, (2**63) - (2**63 - 1))
print(big > 2**62, big == 2**63, (2**53) + 0.0)
print(pow(2, 100), (2**100) // (2**50), (2**100) % 97)
print(True + True, True * 8, False + 3)

# Bool arithmetic stays bool only for bitwise ops.
print(True & False, True | False, True ^ True)

# Nested peeks: item of attribute, attribute of item, and an index that is itself an item.
rows = [Point(1, 2), Point(3, 4)]
print(rows[1].x + rows[0].y, rows[0].total() + rows[1].total())
nested = [0, 1, 2]
nested[nested[1]] = 9
print(nested)
try:
    nested[nested[7]] = 1
except IndexError as err:
    print(type(err).__name__)
nested[nested[0]] += 1
print(nested)
table = {0: 1, 1: 4}
table[table[0]] = 8
print(table)
table[table[0]] += 2
print(table)

# Defaults and keyword calls still bind in order.
def pack(a, b=2, c=3, *, d=4):
    return (a, b, c, d)

print(pack(1), pack(1, c=9), pack(c=8, a=7, d=6))

# Recursion that returns an item, and a method that returns an item.
def first(seq):
    return seq[0]

print(first(xs), first("xyz"))
print(rows[0].shift(5).x)

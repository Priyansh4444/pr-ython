"""Classes based on named tuples in operators, libraries and loops."""

from collections import namedtuple, defaultdict, Counter, deque
import collections, typing, heapq, itertools, functools, operator, json, copy, re, csv, random
from typing import NamedTuple
P = collections.namedtuple("P", "x y")
class Q(P):
    def __str__(self): return "Q!" + super().__str__() + "/" + super().__repr__()
    def total(self): return self.x + self.y
q = Q(1, 2)
print(q, [q], repr(q), q.total(), q._replace(y=5), type(q._replace(y=5)), isinstance(q, P), q == P(1, 2), issubclass(Q, P), Q._fields, Q.__doc__)
print(q < P(1, 3), P(1, 3) > q, sorted([Q(2, 1), P(1, 1)]), q + q, len(q), q[0:1], json.dumps([q]), q in [P(1, 2)], {q: 1}[P(1, 2)])
x, y = q
class R(Q):
    z = 4
    def total(self): return super().total() * self.z
print(R(1, 2).total(), R(1, 2), R.__name__, R._make([3, 4]).total(), R(y=3, x=2))
class Node(typing.NamedTuple):
    cost: int
    name: str = "n"
    def __lshift__(self, n): return ("shift", self.cost, n)
    def __radd__(self, other): return ("radd", other, tuple(self))
    def __mod__(self, o): return NotImplemented
n = Node(1)
print(n << 2, (1,) + n, [1] + [n], n + (1,), 1 + n, n.name, n * 2)
try: print(n | 1)
except TypeError as e: print(e)
try: print(n % 1)
except TypeError as e: print("mod")
def f(a, *args): return a, args
print(f(*n), f(1, *n), max([n, Node(3)]), Node(1) < Node(2), Node(1, "b") > n)
nodes = [Node(i, str(i)) for i in range(50)]
acc = 0
for node in nodes:
    cost, name = node
    acc += cost + len(name) + node.cost
print(acc, sum(m.cost for m in nodes), [m.name for m in nodes if m.cost % 10 == 0], {m.cost: m for m in nodes[:2]})
print([c for c, _ in nodes[:3]], any(m.cost == 3 for m in nodes), next(m for m in nodes if m.name == "7"))
def build():
    T = namedtuple("T", ["a"])
    class L(NamedTuple):
        k: int
        def m(self): return self.k
    return T(1), L(2), L(2).m(), [L(3)], T
print(*build())
print(deque([p for p in [P(1, 2)]]), Counter(a=1), defaultdict(list, {P(1, 2): [1]}), frozenset([P(1, 2)]))
print(str(P("a'b", None)), repr(P(1.5, P(1, [P(1, 2)]))), P(x=b"b", y=...))


class Other:
    calls = 0
    def __radd__(self, o):
        Other.calls += 1
        return NotImplemented
class N(NamedTuple):
    a: int
    def __add__(self, o): return NotImplemented
for l, r in [((1,), Other()), (N(1), Other()), (Other(), N(1)), (Other(), (1,)), ("a", N(1)), (N(1), "a"), ([1], N(1)), (N(1), None)]:
    for op in (lambda a, b: a + b, lambda a, b: a * b, lambda a, b: a - b, lambda a, b: a == b, lambda a, b: a < b):
        try: print(op(l, r))
        except TypeError as e: print(str(e))
print(Other.calls, "%s" % N(1), "x%s" % (N(1),))



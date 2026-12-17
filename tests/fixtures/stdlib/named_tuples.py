"""collections.namedtuple and typing.NamedTuple."""

import copy
import json
from collections import namedtuple, defaultdict, Counter
from dataclasses import dataclass, asdict, astuple
from typing import NamedTuple, Optional


def attempt(label, function):
    try:
        print(label, repr(function()))
    except Exception as error:
        print(label, type(error).__name__, error)


Point = namedtuple("Point", "x y")
Size = namedtuple("Size", ["width", "height"], defaults=(5,))
Renamed = namedtuple("Renamed", "a class a _b 1c ok", rename=True)
One = namedtuple("One", "only")
Empty = namedtuple("Empty", [])
Commas = namedtuple("Commas", "a, b,c", defaults=[1, 2], module="elsewhere")

p = Point(1, 2)
print(p, repr(p), str(p), f"{p}", f"{p!r}", "%s" % (p,), "{}".format(p), "%s-%s" % p)
print(p.x, p.y, p[0], p[-1], p[:1], p[::-1], len(p), list(p), tuple(p), p + (3,), p * 2, (0,) + p)
print(Size(3), Size(3, 4), Size(height=1, width=2), Size._field_defaults, Size._fields)
print(Renamed._fields, Renamed(1, 2, 3, 4, 5, 6))
print(One(1), One._fields, Empty(), Empty._fields, bool(Empty()), One([1, {2}]))
print(Commas(0), Commas, Point, Point.__name__, Point.__doc__, One.__doc__, Commas.__module__)
print(p == (1, 2), (1, 2) == p, p == Point(1, 2), p != Point(1, 3), p < Point(1, 3), p < (0, 9), p == [1, 2])
print({p: 1}[(1, 2)], {(1, 2): 1}[p], p in {(1, 2)}, p in [(1, 2)], 1 in p)
print(isinstance(p, tuple), isinstance(p, Point), isinstance((1, 2), Point), type(p) is Point, type(p) == tuple)
print(type(p).__name__, p.__class__.__name__, issubclass(Point, tuple), issubclass(Point, object), issubclass(Point, list))
x, y = p
first, *rest = Commas(1, 2, 3)
print(x, y, first, rest, [a + b for a, b in [p, Point(3, 4)]], max(Point(1, 5), p), sorted([Point(2, 1), p]))
print(p._asdict(), p._replace(x=10), Point._make([7, 8]), Point._make(c for c in "ab"), Point(**p._asdict()), Point(*p))
print(json.dumps(p), json.dumps({"p": [p]}), json.dumps(p._asdict(), indent=1))
print(getattr(p, "x"), getattr(p, "z", None), hasattr(p, "y"), hasattr(p, "q"), p.count(1), p.index(2))
print([getattr(p, name) for name in p._fields], dict(zip(p._fields, p)))
print(sorted([Point(2, "b"), Point(1, "a")], key=lambda q: q.y, reverse=True), sum(q.x for q in [p, p]))
print(copy.copy(p), copy.copy(p) is p, copy.deepcopy(One([1])), [p, [p]], {"k": p}, (p,), {p})
attempt("missing", lambda: Point(1))
attempt("missing two", lambda: Point())
attempt("missing three", lambda: namedtuple("T", "a b c")())
attempt("many", lambda: Point(1, 2, 3))
attempt("many with default", lambda: Size(1, 2, 3))
attempt("twice", lambda: Point(1, x=2))
attempt("attribute", lambda: p.z)
attempt("set", lambda: setattr(p, "x", 3))
attempt("set other", lambda: setattr(p, "z", 3))
attempt("set method", lambda: setattr(p, "_make", 3))
attempt("replace", lambda: p._replace(z=1))
attempt("make", lambda: Point._make([1]))
attempt("index", lambda: p[5])
attempt("key", lambda: p["a"])
attempt("add", lambda: p + 1)
attempt("add list", lambda: [1] + p)
attempt("less", lambda: p < 3)
attempt("call", lambda: p())
attempt("call field", lambda: p.x())
attempt("negate", lambda: -p)
attempt("format", lambda: format(p, ">3"))
attempt("unpack", lambda: (lambda: [0 for a, b, c in [p]])())
attempt("unpack many", lambda: (lambda: [0 for a, b in [Commas(1)]])())
attempt("key error", lambda: {}[p])
attempt("name", lambda: namedtuple("a b", "x"))
attempt("keyword", lambda: namedtuple("a", "class"))
attempt("duplicate", lambda: namedtuple("a", "x x"))
attempt("underscore", lambda: namedtuple("a", "_x"))
attempt("defaults", lambda: namedtuple("a", "x", defaults=(1, 2)))
Callback = namedtuple("Callback", "call count")
callback = Callback(lambda n: n + 1, 7)
print(callback.call(1), callback.count)


class Vector(namedtuple("Vector", ["x", "y"])):
    __slots__ = ()
    ZERO = 0

    def __new__(cls, x, y=0):
        return super().__new__(cls, float(x), float(y))

    @property
    def length(self):
        return (self.x**2 + self.y**2) ** 0.5

    def __add__(self, other):
        return Vector(self.x + other.x, self.y + other.y)

    def __mul__(self, factor):
        return Vector(self.x * factor, self.y * factor)

    __rmul__ = __mul__

    def __str__(self):
        return f"<{self.x}, {self.y}>"

    @classmethod
    def unit(cls):
        return cls(1)

    @staticmethod
    def name():
        return "vector"

    def base(self):
        return super().__repr__()


v = Vector(3, 4)
print(v, repr(v), [v], v.length, v + Vector(1), v * 2, 2 * v, Vector.unit(), Vector.name(), v.base(), v.ZERO)
print(v._replace(x=1), Vector._make([1, 2]), isinstance(v, Vector), v == (3.0, 4.0), tuple(v), v[1:], Vector.__name__)
print(Vector.ZERO, f"{v}", "%s" % (v,), str([v]), v < Vector(5))


class Employee(NamedTuple):
    """Someone."""

    name: str
    id: int = 3
    boss: Optional["Employee"] = None
    LIMIT = 9

    def title(self) -> str:
        return f"{self.name}#{self.id}"

    @property
    def chain(self):
        return [self.name] + (self.boss.chain if self.boss else [])

    def __repr__(self):
        return f"E({self.name})"


boss = Employee("Ann")
worker = Employee("Bob", id=4, boss=boss)
print(boss, worker, [worker, boss], worker.title(), worker.chain, Employee._fields, Employee._field_defaults, Employee.__doc__)
print(worker.boss.name, Employee.LIMIT, worker.LIMIT, worker._asdict(), worker._replace(boss=None), str(worker))
Pair = NamedTuple("Pair", [("left", int), ("right", str)])
print(Pair(1, "a"), Pair._fields)


def local():
    class Inner(NamedTuple):
        a: int
        b: float = 0.5

    made = namedtuple("Made", "q")
    return Inner(1), made(2), made


print(local())


def bad(source):
    try:
        source()
    except Exception as error:
        print(type(error).__name__, error)


def order():
    class Bad(NamedTuple):
        x: int = 1
        z: int = 2
        y: int


def private():
    class Bad(NamedTuple):
        _x: int


def overwrite():
    class Bad(NamedTuple):
        x: int

        def _asdict(self):
            return 1


for source in (order, private, overwrite):
    bad(source)


@dataclass
class Holder:
    point: Point
    many: list


print(Holder(p, [v]), asdict(Holder(p, [p])), astuple(Holder(p, [p])))
total = 0
for i in range(3000):
    q = Point(i, i + 1)
    total += q.x * q.y + q[0]
    a, b = q
    total -= a
print(total)
groups = defaultdict(list)
for word in ["a", "bb", "cc"]:
    groups[One(len(word))].append(word)
print(dict(groups), Counter([p, Point(1, 2), (1, 2)]))

# %% plain_class
class Point:
    def __init__(self, x, y):
        self.x = x
        self.y = y
    def moved(self, dx):
        return Point(self.x + dx, self.y)
point = Point(0, 1)
for i in range(200_000):
    point = point.moved(1)
print(point.x)
# %% properties_and_inheritance
class Shape:
    def __init__(self, size):
        self._size = size
    @property
    def size(self):
        return self._size
    def area(self):
        return 0
class Square(Shape):
    def __init__(self, size):
        super().__init__(size)
    def area(self):
        return self.size * self.size
print(sum(Square(i).area() for i in range(80_000)))
# %% dataclass
from dataclasses import dataclass, field, asdict, replace
@dataclass(order=True)
class Item:
    rank: int
    name: str = "x"
    tags: list = field(default_factory=list)
items = [Item(i * 7919 % 10_007, f"n{i}") for i in range(20_000)]
items.sort()
print(items[0], asdict(items[-1]), replace(items[1], rank=0))
# %% operators
class Vector:
    __slots__ = ("x", "y")
    def __init__(self, x, y):
        self.x, self.y = x, y
    def __add__(self, other):
        return Vector(self.x + other.x, self.y + other.y)
    def __eq__(self, other):
        return self.x == other.x and self.y == other.y
    def __hash__(self):
        return hash((self.x, self.y))
total = Vector(0, 0)
for i in range(80_000):
    total = total + Vector(i, 1)
print(total.x, total.y, len({Vector(i % 50, 0) for i in range(20_000)}))
# %% iterator_protocol
class Countdown:
    def __init__(self, n):
        self.n = n
    def __iter__(self):
        return self
    def __next__(self):
        if self.n == 0:
            raise StopIteration
        self.n -= 1
        return self.n
print(sum(Countdown(150_000)))
# %% enum_and_namedtuple
from collections import namedtuple
from enum import Enum
class Colour(Enum):
    RED = 1
    BLUE = 2
Pixel = namedtuple("Pixel", "x y colour")
pixels = [Pixel(i, i + 1, Colour.RED if i % 2 else Colour.BLUE) for i in range(60_000)]
print(sum(p.x for p in pixels if p.colour is Colour.RED), pixels[0]._asdict())
# %% typed_dict_records
rows = [{"id": i, "name": f"n{i % 100}", "size": i % 13} for i in range(60_000)]
by_name = {}
for row in rows:
    entry = by_name.setdefault(row["name"], {"count": 0, "size": 0})
    entry["count"] += 1
    entry["size"] += row["size"]
print(sorted(by_name.items(), key=lambda pair: -pair[1]["size"])[:3])
# %% getattr_dispatch
class Visitor:
    def visit(self, node):
        return getattr(self, "visit_" + node[0], self.other)(node)
    def visit_num(self, node):
        return node[1]
    def visit_add(self, node):
        return self.visit(node[1]) + self.visit(node[2])
    def other(self, node):
        raise TypeError(node)
tree = ("num", 1)
for i in range(200):
    tree = ("add", tree, ("num", i))
visitor = Visitor()
print(sum(visitor.visit(tree) for _ in range(300)))

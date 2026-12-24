"""Objects that say how they are hashed and what they equal, as keys of dicts and members of sets."""
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from functools import lru_cache


class Vector:
    __slots__ = ("x", "y")

    def __init__(self, x, y):
        self.x, self.y = x, y

    def __eq__(self, other):
        if not isinstance(other, Vector):
            return NotImplemented
        return self.x == other.x and self.y == other.y

    def __hash__(self):
        return hash((self.x, self.y))

    def __repr__(self):
        return f"Vector({self.x}, {self.y})"


names = {Vector(1, 2): "first", Vector(3, 4): "second"}
print(names[Vector(1, 2)], Vector(3, 4) in names, Vector(4, 3) in names, names.get(Vector(9, 9), "none"))
names[Vector(1, 2)] = "again"
print(len(names), names)
print(names.pop(Vector(3, 4)), len(names), names.setdefault(Vector(5, 5), "new"), list(names))
del names[Vector(1, 2)]
try:
    names[Vector(1, 2)]
except KeyError as error:
    print("missing", error)

points = {Vector(i % 7, i % 3) for i in range(100)}
print(len(points), Vector(6, 2) in points, sorted((p.x, p.y) for p in points)[:4])
print(list(points)[:5], hash(Vector(1, 2)) == hash((1, 2)), hash(Vector(1, 2)))
points.add(Vector(0, 0))
points.discard(Vector(1, 1))
points.remove(Vector(2, 2))
print(len(points), len(points | {Vector(100, 1)}), len(points & {Vector(0, 0), Vector(1, 1)}))
print(points - {Vector(0, 0)} == {p for p in points if p != Vector(0, 0)})
print({(Vector(1, 1), "a"): 1}[(Vector(1, 1), "a")], (Vector(1, 1), "b") in {(Vector(1, 1), "a")})
print(frozenset([Vector(1, 1), Vector(1, 1)]) == frozenset([Vector(1, 1)]))
print(Counter(Vector(i % 2, 0) for i in range(5)).most_common())
groups = defaultdict(list)
for i in range(6):
    groups[Vector(i % 2, i % 2)].append(i)
print(dict(groups), dict.fromkeys([Vector(1, 1), Vector(1, 1)], 0))
print([Vector(1, 1)] == [Vector(1, 1)], Vector(1, 1) in [Vector(1, 1)], [Vector(1, 1)].index(Vector(1, 1)))


@lru_cache(maxsize=None)
def length(vector):
    print("computing", vector)
    return vector.x ** 2 + vector.y ** 2


print(length(Vector(3, 4)), length(Vector(3, 4)), length.cache_info().hits)


class Name:
    def __init__(self, text):
        self.text = text
        self.uses = 0

    def _key(self):
        return self.text.lower()

    def __eq__(self, other):
        return isinstance(other, Name) and self._key() == other._key()

    def __hash__(self):
        return hash(self._key())


words = {}
for text in "The the cat THE Cat dog".split():
    name = Name(text)
    name.uses += 1
    words[name] = words.get(name, 0) + 1
print([(name.text, count) for name, count in words.items()])
known = Name("x")
seen = {known}
known.uses = 5
print(known in seen, Name("X") in seen, Name("y") in seen)


class ByNumber:
    """Only hashes; two of them are never equal."""

    def __init__(self, number):
        self.number = number

    def __hash__(self):
        return self.number % 3


first, second = ByNumber(1), ByNumber(4)
table = {first: "a", second: "b"}
print(table[first], table[second], ByNumber(1) in table, hash(second))


class Minus:
    def __hash__(self):
        return -1


class Large:
    def __hash__(self):
        return 2 ** 80 + 1


class Truth:
    def __hash__(self):
        return True


print(hash(Minus()), hash(Large()) == hash(2 ** 80 + 1), hash(Truth()), len({Minus(): 1}))


class Unhashable:
    def __eq__(self, other):
        return True


class Never:
    __hash__ = None


class Derived(Vector):
    """Has the hash of its base."""


class Broken(Vector):
    def __eq__(self, other):
        return True


for value in (Unhashable(), Never(), Broken(1, 2)):
    try:
        hash(value)
    except TypeError as error:
        print(error)
    try:
        {value: 1}
    except TypeError as error:
        print("not a key")
print(hash(Derived(1, 2)) == hash(Vector(1, 2)), Derived(1, 2) in {Vector(1, 2)})


@dataclass(frozen=True)
class Point:
    x: int
    y: int = 0
    note: str = field(default="", compare=False)

    @property
    def double(self):
        return Point(self.x * 2, self.y * 2)


@dataclass(frozen=True, order=True)
class Edge:
    start: Point
    end: Point


print({Point(1), Point(1, 0, "same"), Point(2)}, hash(Point(1, 2)) == hash((1, 2)), Point(3) == Point(3, note="n"))
print({Edge(Point(1), Point(2)): 5}[Edge(Point(1), Point(2, note="other"))], Point(1, 2).double)
distances = {Point(x, y): abs(x) + abs(y) for x in range(-2, 3) for y in range(-2, 3)}
print(sum(distances.values()), distances[Point(-2, 2)], Point(3, 3) in distances)


mixed = [1, Vector(1, 1), "a", Vector(2, 2), Vector(1, 1)]
print(mixed.count(Vector(1, 1)), mixed.index(Vector(2, 2)), tuple(mixed).index(Vector(1, 1)), mixed.index(Vector(1, 1), 2))
mixed.remove(Vector(1, 1))
print(mixed)
try:
    mixed.index(Vector(8, 8))
except ValueError as error:
    print(error)
print(length.cache_info(), length.cache_info().hits, length.cache_info()[1])

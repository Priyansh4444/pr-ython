# `__new__`, copies of objects, attributes worked out once, comparisons made of others, and
# conversions to numbers.
import copy
import dataclasses
import functools
import math
from abc import ABC, abstractmethod


class Single:
    made = None

    def __new__(cls, *args, **options):
        if cls.made is None:
            cls.made = super().__new__(cls)
            cls.made.count = 0
        return cls.made

    def __init__(self, step=1):
        self.count += step


print(Single() is Single(5), Single.made.count, Single(step=10).count)


class Degrees:
    def __new__(cls, value):
        if value is None:
            return "nothing"
        self = object.__new__(cls)
        self.value = value
        return self

    def __init__(self, value):
        self.seen = [value]

    def __float__(self):
        return float(self.value)

    def __int__(self):
        return int(self.value)

    def __floor__(self):
        return math.floor(self.value)

    def __ceil__(self):
        return math.ceil(self.value)

    def __trunc__(self):
        return math.trunc(self.value)

    def __divmod__(self, other):
        return ("divided by", other) if isinstance(other, int) else NotImplemented

    def __rdivmod__(self, other):
        return ("divides", other)


class Kelvin(Degrees):
    pass


hot = Kelvin(36.6)
print(Degrees(None), type(hot).__name__, hot.seen, float(hot), int(hot), list(map(int, [hot, "7"])), list(map(float, [hot])))
print(math.floor(hot), math.ceil(hot), math.trunc(hot), round(math.sqrt(hot), 6), divmod(hot, 3), divmod(3, hot))
for wrong in (lambda: divmod(hot, "x"), lambda: divmod("x", 3), lambda: Kelvin()):
    try:
        print(wrong())
    except TypeError as error:
        print(type(error).__name__)


class Shape(ABC):
    def __init__(self, size):
        self.size = size

    @abstractmethod
    def area(self): ...

    @functools.cached_property
    def label(self):
        print("working out")
        return f"{type(self).__name__} of {self.area()}"


class Square(Shape):
    def area(self):
        return self.size**2


try:
    Shape(1)
except TypeError as error:
    print(error)
square = Square(4)
print(square.label, square.label, square.__dict__)
square.size = 5
print(square.label)
del square.label
print(square.label)
square.label = "mine"
print(square.label, isinstance(3, Shape))


@Shape.register
class Outsider:
    pass


Shape.register(int)
print(isinstance(Outsider(), Shape), issubclass(Outsider, Shape), isinstance(3, Shape), isinstance(True, Shape))
print(isinstance("3", Shape), issubclass(bool, Shape))


@functools.total_ordering
class Version:
    def __init__(self, text):
        self.parts = [int(part) for part in text.split(".")]

    def __lt__(self, other):
        if not isinstance(other, Version):
            return NotImplemented
        return self.parts < other.parts

    def __eq__(self, other):
        return isinstance(other, Version) and self.parts == other.parts

    def __repr__(self):
        return ".".join(map(str, self.parts))


@functools.total_ordering
class Least:
    def __init__(self, n):
        self.n = n

    def __ge__(self, other):
        return self.n >= other.n

    def __eq__(self, other):
        return self.n == other.n


for one, other in (("1.2", "1.10"), ("1.10", "1.10"), ("2", "1.10")):
    a, b = Version(one), Version(other)
    print(a < b, a <= b, a > b, a >= b, a == b, a != b, max(a, b), sorted([b, a]))
    a, b = Least(len(one)), Least(len(other))
    print(a < b, a <= b, a > b, a >= b)
for compare in (lambda: Version("1") <= 3, lambda: 3 > Version("1")):
    try:
        compare()
    except TypeError as error:
        print(error)
try:
    functools.total_ordering(Outsider)
except ValueError as error:
    print(error)


class Node:
    def __init__(self, name, *children):
        self.name, self.children, self.extra = name, list(children), {"tags": ["a"], "me": self}


tree = Node("root", Node("leaf"), Node("leaf 2"))
shallow, deep = copy.copy(tree), copy.deepcopy(tree)
tree.children[0].name = "changed"
tree.children.append(None)
tree.extra["tags"].append("b")
tree.name = "new root"
for node in (tree, shallow, deep):
    print(node.name, [child and child.name for child in node.children], node.extra["tags"], node.extra["me"] is node)
print(type(deep) is Node, deep is not tree, deep.children[0].extra["me"] is deep.children[0])


class Handled:
    def __init__(self, items):
        self.items = items

    def __copy__(self):
        print("copying")
        return Handled(self.items + ["copied"])

    def __deepcopy__(self, memo):
        print("deeply", type(memo).__name__)
        return Handled(["deep"])


both = [Handled([1])] * 2
print(copy.copy(both[0]).items, [item.items for item in copy.deepcopy(both)], copy.copy(both)[0] is both[0])
print(copy.deepcopy({"k": (1, [2]), (3, 4): {5}}))


def helper():
    """What it does."""


helper.__name__ = "assistant"
print(helper.__name__, helper.__doc__, (lambda: 0).__doc__, Node.__init__.__doc__)
helper.__doc__ = "Something else."
print(helper.__doc__)


@dataclasses.dataclass(frozen=True)
class Span:
    start: int
    end: int
    width: int = dataclasses.field(init=False, default=0)

    def __post_init__(self):
        object.__setattr__(self, "width", self.end - self.start)


print(Span(2, 7), Span(2, 7) == copy.deepcopy(Span(2, 7)), copy.copy(Span(1, 2)).width)

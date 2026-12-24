"""`__slots__`, and the special methods of one operand."""
from dataclasses import dataclass, field


class Vector:
    __slots__ = ("x", "y")

    def __init__(self, x, y=0):
        self.x, self.y = x, y

    def __neg__(self):
        return Vector(-self.x, -self.y)

    def __pos__(self):
        return self

    def __invert__(self):
        return Vector(self.y, self.x)

    def __abs__(self):
        return (self.x ** 2 + self.y ** 2) ** 0.5

    def __round__(self, digits=None):
        return Vector(round(self.x, digits), round(self.y, digits))

    def __format__(self, spec):
        return f"<{self.x:{spec}}|{self.y:{spec}}>" if spec else "plain"

    def __str__(self):
        return f"({self.x}, {self.y})"


v = Vector(3.14159, 4)
print(-v, +v, ~v, abs(Vector(3, 4)), round(v, 2), round(v), - - v)
print(f"{v:.1f} {v} {v!s:>20} {'{:06.2f}'.format(v)} {format(v, '.0f')} {format(v)}")
try:
    v.z = 1
except AttributeError as error:
    print(error)
try:
    setattr(v, "z", 1)
except AttributeError as error:
    print(error)
print(hasattr(v, "z"), hasattr(v, "x"), getattr(v, "z", "no"), Vector.__slots__)
del v.x
try:
    print(v.x)
except AttributeError as error:
    print(error)
v.x = 7
v.x += 1
print(v.x)


class Base:
    __slots__ = ["name"]
    kind = "base"


class Child(Base):
    __slots__ = "size"

    def __init__(self):
        self.name, self.size = "n", 2


class Open(Base):
    pass


child = Child()
print(child.name, child.size, child.kind)
for name in ("kind", "other"):
    try:
        setattr(child, name, 1)
    except AttributeError as error:
        print(error)
opened = Open()
opened.anything = opened.name = 5
print(opened.anything, opened.name)
try:
    class Conflict:
        __slots__ = ("a",)
        a = 1
except ValueError as error:
    print(error)

nodes = []
for i in range(3000):
    node = Vector(i, i * 2)
    node.x += 1
    nodes.append(node)
print(sum(node.x * node.y for node in nodes))
for node in nodes:
    node.x, node.y = node.y, node.x
print(sum(node.x - node.y for node in nodes))


class Tally:
    __slots__ = ()

    def __index_like__(self):
        return 1


for operand in (Tally(), "text", None):
    for operation in (lambda o: -o, lambda o: ~o, abs, round):
        try:
            print(operation(operand))
        except TypeError as error:
            print(error)


@dataclass(slots=True)
class Row:
    key: int
    values: list = field(default_factory=list)
    total: int = field(init=False, default=0)

    def __post_init__(self):
        self.total = sum(self.values)


row = Row(1, [1, 2, 3])
print(row, row.total, Row(2))
try:
    row.other = 1
except AttributeError as error:
    print(error)


@dataclass
class Checked:
    low: int
    high: int

    def __post_init__(self):
        if self.low > self.high:
            raise ValueError(f"{self.low} > {self.high}")


print(Checked(1, 2))
try:
    Checked(3, 2)
except ValueError as error:
    print("invalid:", error)

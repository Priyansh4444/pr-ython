"""Enumerations whose members are no numbers or strings."""
import copy
import json
from collections import Counter, defaultdict
from dataclasses import asdict, dataclass
from enum import Enum, Flag, auto, unique


def attempt(function):
    try:
        print(function())
    except Exception as error:
        print(type(error).__name__, error, sep=": ")


class Color(Enum):
    """Some colours."""

    RED = 1
    GREEN = 2
    CRIMSON = RED
    BLUE = auto()

    @property
    def title(self):
        return self.name.title()

    @classmethod
    def first(cls):
        return next(iter(cls))

    @staticmethod
    def twice(x):
        return x * 2

    def describe(self):
        return f"{self.name}={self.value}"


class Planet(Enum):
    EARTH = (5.976e24, 6.37814e6)
    MARS = (6.421e23, 3.3972e6)

    def __init__(self, mass, radius):
        self.mass = mass
        self.radius = radius

    @property
    def gravity(self):
        return 6.673e-11 * self.mass / (self.radius * self.radius)


class Shape(Enum):
    SQUARE = "square"
    CIRCLE = "circle"

    @classmethod
    def _missing_(cls, value):
        for member in cls:
            if isinstance(value, str) and member.value == value.lower():
                return member
        return None


class Side(Enum):
    def _generate_next_value_(name, start, count, last_values):
        return name.lower() + str(count)

    NORTH = auto()
    SOUTH = auto()


class Perm(Flag):
    R = auto()
    W = auto()
    X = auto()
    RW = R | W


class Op(Enum):
    ADD = "+"
    SUB = "-"

    def __call__(self, a, b):
        return a + b if self is Op.ADD else a - b

    def __repr__(self):
        return f"Op({self.value})"

    def __lt__(self, other):
        return self.value < other.value


class Size(Enum):
    S = (1, "small")
    L = (3, "large")

    def __init__(self, number, label):
        self._value_ = number
        self.label = label


class Mixed(Enum):
    A = (1, "one")
    B = [1, 2]
    C = 1.5
    D = None
    E = True
    _F = frozenset([1])


class Base(Enum):
    def hi(self):
        return "hi " + self.name


class Derived(Base):
    ONE = 1


@dataclass
class Job:
    color: Color = Color.RED
    count: int = 0


print(Color.RED, repr(Color.RED), Color.RED.name, Color.RED.value, Color.CRIMSON, Color.CRIMSON is Color.RED)
print(list(Color), len(Color), Color.BLUE.value, Color["GREEN"], Color(3), list(reversed(Color)))
print(Color.RED == Color.RED, Color.RED == 1, Color.RED != Color.BLUE, Color.RED is Color.RED, bool(Color.RED))
print(Color.__members__.items(), list(Color.__members__), "RED" in Color.__members__, len(Color.__members__))
for name, member in Color.__members__.items():
    print(name, member, member.name)
print(Color.RED.title, Color.first(), Color.twice(4), Color.GREEN.describe(), Color.__doc__, Color.__name__)
print(Color, type(Color.RED), Color.RED.__class__ is Color, isinstance(Color.RED, Color), isinstance(Color.RED, Enum))
print(isinstance(Color.RED, int), issubclass(Color, Enum), Color.RED in Color, 1 in Color, 9 in Color, "RED" in Color)
print(f"{Color.RED}", f"{Color.RED:>12}|", f"{Color.RED!r:<20}|", "%s %r" % (Color.RED, Color.RED), "{}".format(Color.BLUE))
print(getattr(Color, "RED"), getattr(Color.RED, "value"), hasattr(Color, "NO"), Color.RED._value_, Color.RED._name_)
print(Color._value2member_map_[1], 2 in Color._value2member_map_, Color._member_names_)
for function in [
    lambda: Color(9),
    lambda: Color("RED"),
    lambda: Color["NO"],
    lambda: Color.NOPE,
    lambda: setattr(Color, "RED", 4),
    lambda: setattr(Color.RED, "value", 4),
    lambda: setattr(Color.RED, "name", 4),
    lambda: Color.RED < Color.BLUE,
    lambda: sorted(Color),
    lambda: Color.RED + 1,
    lambda: json.dumps(Color.RED),
    lambda: Shape("triangle"),
    lambda: Shape(3),
    lambda: Perm(8),
    lambda: Perm("a"),
    lambda: Perm(-9),
]:
    attempt(function)

print(round(Planet.EARTH.gravity, 6), Planet.EARTH.value, Planet.MARS.mass, repr(Planet.EARTH))
print(Planet((6.421e23, 3.3972e6)), Planet(6.421e23, 3.3972e6), Shape("SQUARE"), Shape("circle"))
print(Side.NORTH.value, Side.SOUTH.value, list(Side), Derived.ONE.hi(), isinstance(Derived.ONE, Base), list(Base))
print(Op.ADD(1, 2), Op.SUB(5, 3), Op.ADD, [Op.SUB], f"{Op.ADD!r}", sorted(Op), max(Op), Op.ADD < Op.SUB, Op.ADD > Op.SUB)
print(Mixed.A, Mixed.A.value, list(Mixed), Mixed([1, 2]), [1, 2] in Mixed, [9] in Mixed, Mixed(None), Mixed(1.5))

print(Size.S.value, Size.L.label, Size((3, "large")), repr(Size.S), 1 in Size, (1, "small") in Size)
attempt(lambda: Size(3))

print(Job(), Job(Color.BLUE) == Job(Color.BLUE), asdict(Job(Color.GREEN, 2)), Job().color is Color.RED)
groups = defaultdict(list)
for color in [Color.RED, Color.BLUE, Color.RED]:
    groups[color].append(color.value)
print(dict(groups), Color.RED in groups, Counter([Color.RED, Color.RED, Color.BLUE]), {c.name: c for c in Color})
print(copy.copy(Color.RED) is Color.RED, copy.deepcopy([Color.RED, {"a": Color.BLUE}]), {Color.RED, Color.CRIMSON})
print(sorted(Color, key=lambda c: -c.value), json.dumps({"a": Color.RED}, default=lambda member: member.name))
print({Color.RED: "x"}.get(Color.CRIMSON), {Color.RED, Color.BLUE} == {Color.BLUE, Color.RED}, (Color.RED, 1) == (Color.RED, 1))

print(Perm.R, repr(Perm.R | Perm.X), Perm.RW, Perm.R | Perm.W, (Perm.R | Perm.W) is Perm.RW, ~Perm.R, Perm.R & Perm.W)
print(repr(Perm(0)), Perm(0).name, bool(Perm(0)), bool(Perm.R), Perm.R in Perm.RW, Perm.X in Perm.RW, Perm(5), Perm(7))
print(list(Perm), len(Perm), list(Perm.RW), list(Perm.R | Perm.X), len(Perm.RW), Perm.R ^ Perm.RW, (Perm.R | Perm.X).name)
print(8 in Perm, 1 in Perm, 3 in Perm, "a" in Perm, Perm.R in Perm, list(Perm.__members__), Perm(-1), Perm.RW.value)
mode = Perm(0)
for flag in Perm:
    mode |= flag
mode &= ~Perm.W
print(mode, Perm.W in mode, mode == Perm.R | Perm.X)

Made = Enum("Made", "X Y Z")
Listed = Enum("Listed", ["P", "Q"], start=5)
Given = Enum("Given", {"u": 1, "v": "w"})
Pairs = Enum("Pairs", [("a", 1), ("b", 2), ("c", 1)])
Bits = Flag("Bits", "a b c")
print(Made.X, list(Made), repr(Made.Y), Made, list(Listed), list(Given), list(Pairs), Pairs.c, list(Bits), Bits.a | Bits.c)


def duplicates():
    @unique
    class Twice(Enum):
        A = 1
        B = 1
        C = 1

    return Twice


def extended():
    class More(Color):
        PINK = 4


def reused():
    class Reused(Enum):
        A = 1
        A = 2


for function in [duplicates, extended, reused]:
    attempt(function)

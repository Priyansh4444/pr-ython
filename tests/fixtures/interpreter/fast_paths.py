"""Edge cases for interpreter fast paths: unpack, calls, instantiation, quick methods, slices, comps."""

from abc import ABC, abstractmethod
from dataclasses import dataclass

# 1. Unpacking 2/3-tuples and 2-lists (including self-mutation during unpack).
a, b = (1, 2)
c, d, e = (3, 4, 5)
print(a, b, c, d, e)
pair = [10, 20]
x, y = pair
print(x, y)
pair2 = [1, 2]
pair2[0], pair2[1] = pair2
print(pair2)
for bad in [(1,), (1, 2, 3), [1]]:
    try:
        u, v = bad
    except ValueError as err:
        print(type(err).__name__, err)
s0, *rest, s1 = (1, 2, 3, 4)
print(s0, rest, s1)


# 2. Keyword calls, defaults, closures, *args, **kwargs, and >8 arguments.
def kw_fn(a, b=10, c=20, *, d=30):
    return (a, b, c, d)


print(kw_fn(1), kw_fn(1, c=3), kw_fn(c=3, a=1, d=4), kw_fn(1, 2, 3, d=4))


def kw_order(order):
    def rec(label, val):
        order.append(label)
        return val

    def f(a, b=0, c=0):
        return (a, b, c)

    res = f(rec("a", 1), c=rec("c", 3), b=rec("b", 2))
    return res, order


print(kw_order([]))


def kw_capture(a, b=5):
    return lambda x: a + b + x


print(kw_capture(b=2, a=3)(4))


def many(a, b, c, d, e, f, g, h, i=9):
    return a + b + c + d + e + f + g + h + i


print(many(1, 2, 3, 4, 5, 6, 7, 8), many(1, 2, 3, 4, 5, 6, 7, 8, i=10))


def plain3(a, b, c):
    return (a, b, c)


t3 = (7, 8, 9)
print(plain3(*t3))

for call in [
    lambda: kw_fn(1, a=2),
    lambda: kw_fn(1, nope=2),
    lambda: kw_fn(),
]:
    try:
        call()
    except TypeError as err:
        print(type(err).__name__)


# 3. Direct class instantiation and quick-named user methods.
class Base:
    def __init__(self, x, y=2):
        self.x = x
        self.y = y

    def add(self, n):
        return self.x + n

    def get(self, k, default=0):
        return (self.x, k, default)


class Child(Base):
    def __init__(self, x, y, z):
        super().__init__(x, y)
        self.z = z

    @property
    def total(self):
        return self.x + self.y + self.z


ch = Child(1, 2, 3)
print(ch.x, ch.y, ch.z, ch.total, ch.add(10), ch.get("a", 9))


class BadInit:
    def __init__(self, v):
        self.v = v
        return 42


try:
    BadInit(1)
except TypeError as err:
    print(type(err).__name__, err)


class Abs(ABC):
    @abstractmethod
    def go(self):
        pass


try:
    Abs()
except TypeError as err:
    print(type(err).__name__)


class MyErr(Exception):
    pass


print(str(MyErr("boom")))


@dataclass
class Pt:
    x: int
    y: int = 5


print(Pt(3), Pt(y=9, x=4))


# 4. Short [x.attr for x in list] comprehensions.
class Item:
    kind = "item"

    def __init__(self, v):
        self.v = v


class WithProp:
    def __init__(self, v):
        self._v = v

    @property
    def v(self):
        return self._v * 10


xs = [Item(i) for i in range(4)]
print([o.v for o in xs], [o.kind for o in xs])
print([o.v for o in [Item(1), WithProp(2)]])
print([o.v for o in [Item(i) for i in range(20)]])
class Plain:
    pass


try:
    _ = [o.v for o in [Item(1), Plain()]]
except AttributeError as err:
    print(type(err).__name__, err)


class MutGetter:
    def __init__(self, box, v):
        self.box = box
        self._v = v

    @property
    def v(self):
        if len(self.box) < 3:
            self.box.append(Item(99))
        return self._v


box = []
box.extend([MutGetter(box, 1), Item(2)])
print([o.v for o in box])


# 5. Slices of plain values and mixed values.
plain = [None, ..., True, False, 1, 2, -3, 1.5, -0.0]
sl = plain[1:8]
plain[4] = 999
print(sl, plain[4])
mixed = [1, "a", [2], None, 3.5]
msl = mixed[:]
mixed[2].append(3)
print(msl)


# 6. Properties with 0..4 locals and raising getters.
class Props:
    @property
    def p0(self):
        return 7

    @property
    def p4(self):
        a = 1
        b = 2
        c = 3
        d = 4
        return a + b + c + d

    @property
    def boom(self):
        raise ValueError("bad prop")


pr = Props()
print(pr.p0, pr.p4)
try:
    _ = pr.boom
except ValueError as err:
    print(type(err).__name__, err)

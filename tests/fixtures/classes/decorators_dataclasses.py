import functools
from dataclasses import dataclass, field, asdict, astuple


class AppError(Exception):
    pass


class NotFound(AppError):
    def __init__(self, key):
        super().__init__(f"missing {key}")
        self.key = key


class Coded(Exception):
    def __init__(self, code, msg):
        self.code = code
        self.msg = msg

    def __str__(self):
        return f"[{self.code}] {self.msg}"


try:
    raise NotFound("x")
except AppError as e:
    print(type(e).__name__, e, e.key, e.args, repr(e), isinstance(e, Exception))

try:
    raise Coded(4, "bad")
except Exception as e:
    print(e, e.code)

try:
    try:
        raise AppError
    except AppError as e:
        print("caught bare", repr(e))
        raise NotFound(1) from e
except NotFound as e:
    print("chained", e.__cause__.__class__.__name__)


def log(fn):
    @functools.wraps(fn)
    def wrapper(*args, **kwargs):
        print("call", fn.__name__, args, kwargs)
        return fn(*args, **kwargs)
    return wrapper


def repeat(n):
    def deco(fn):
        def inner(*a):
            return [fn(*a) for _ in range(n)]
        return inner
    return deco


@log
def add(a, b=2):
    return a + b


@repeat(3)
def hello(x):
    return x + "!"


print(add(1), add(1, b=5), add.__name__, hello("hi"))


@functools.lru_cache(maxsize=None)
def fib(n):
    return n if n < 2 else fib(n - 1) + fib(n - 2)


@functools.cache
def slow(n):
    print("computing", n)
    return n * n


print(fib(80), slow(3), slow(3), slow(4))


@dataclass
class Point:
    x: int
    y: int = 0
    tags: list = field(default_factory=list)


@dataclass(order=True)
class Version:
    major: int
    minor: int = 0


p = Point(1)
q = Point(1, 0)
print(p, p == q, p is q, asdict(p), astuple(Point(2, 3, ["a"])))
p.tags.append("t")
print(p, q.tags)
print(sorted([Version(1, 2), Version(0, 9), Version(1, 0)]), Version(1) < Version(1, 1))
try:
    Point()
except TypeError as e:
    print("TE", e)


class Base:
    registry = {}

    def __init_subclass_like(cls):
        pass

    @classmethod
    def register(cls, name):
        def deco(c):
            cls.registry[name] = c
            return c
        return deco


@Base.register("a")
class A(Base):
    def run(self):
        return "A"


print(Base.registry["a"]().run(), sorted(Base.registry))


class Temp:
    def __init__(self):
        self._c = 0

    @property
    def c(self):
        return self._c

    @c.setter
    def c(self, v):
        if v < -273:
            raise ValueError("too cold")
        self._c = v


t = Temp()
t.c = 25
print(t.c)
try:
    t.c = -300
except ValueError as e:
    print(e)


class Stack:
    def __init__(self):
        self.items = []

    def push(self, x):
        self.items.append(x)

    def pop(self):
        return self.items.pop()

    def __len__(self):
        return len(self.items)


s = Stack()
for i in range(5):
    s.push(i)
print(len(s), s.pop(), len(s), bool(s))


class Shape:
    def area(self):
        raise NotImplementedError

    def describe(self):
        return f"{type(self).__name__} with area {self.area():.2f}"


class Circle(Shape):
    def __init__(self, r):
        self.r = r

    def area(self):
        return 3.14159 * self.r ** 2


class Sq(Shape):
    def __init__(self, s):
        self.s = s

    def area(self):
        return self.s ** 2


for sh in [Circle(1), Sq(2)]:
    print(sh.describe())

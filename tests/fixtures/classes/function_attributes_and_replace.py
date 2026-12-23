"""Attributes that programs give functions, and dataclasses.replace."""

import dataclasses
import functools
from dataclasses import dataclass, field, replace


def counted(function):
    @functools.wraps(function)
    def wrapper(*args):
        wrapper.calls += 1
        return function(*args)

    wrapper.calls = 0
    return wrapper


@counted
def add(a, b):
    return a + b


print(add(1, 2), add(3, 4), add.calls, add.__name__)


def plain():
    pass


print(hasattr(plain, "tag"), getattr(plain, "tag", "none"))
plain.tag = "x"
setattr(plain, "order", 3)
print(plain.tag, plain.order, hasattr(plain, "tag"))
try:
    print(plain.missing)
except AttributeError as error:
    print(error)


@functools.wraps(plain)
def copy():
    pass


print(copy.tag, copy.order)
plain.tag = "y"
copy.order += 1
print(copy.tag, plain.order, copy.order)


def cached(n):
    if n in cached.seen:
        return cached.seen[n]
    cached.seen[n] = n * n
    return cached.seen[n]


cached.seen = {}
print(cached(3), cached(3), cached(4), cached.seen)


class Routes:
    def index(self):
        return "index"

    index.path = "/"


print(Routes.index.path, Routes().index())

double = lambda x: x * 2
double.label = "twice"
print(double.label, double(4))


@dataclass
class Item:
    name: str
    rank: int = 1
    tags: list = field(default_factory=list)


@dataclass
class Special(Item):
    extra: str = "e"


first = Item("a", 5, ["t"])
second = replace(first, rank=0)
print(first, second, second.tags is first.tags)
print(dataclasses.replace(second), replace(second) == second, replace(first, name="b", tags=[]))
print(replace(Special("s"), extra="f", rank=9))
try:
    replace(first, colour="red")
except TypeError:
    print("no such field")

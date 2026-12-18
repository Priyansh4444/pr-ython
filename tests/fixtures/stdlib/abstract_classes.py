"""Abstract methods of abc: what keeps a class from being instantiated."""
import abc
from abc import ABC, ABCMeta, abstractmethod
from dataclasses import dataclass

class Shape(ABC):
    """A shape."""
    @abstractmethod
    def area(self):
        """The area."""
        return 0

    @property
    @abstractmethod
    def name(self): ...

    def describe(self):
        return f"{self.name}: {self.area():.2f}"

class Square(Shape):
    def __init__(self, side):
        self.side = side
    def area(self):
        return self.side ** 2 + super().area()
    @property
    def name(self):
        return "square"

class Partial(Shape):
    def area(self):
        return 1

for cls in (Shape, Partial, Square):
    try:
        print(cls(3).describe() if cls is Square else cls())
    except TypeError as error:
        print(type(error).__name__, error)
print(Shape.__doc__, ABC.__doc__, ABC.__name__, ABC.__module__, ABC.__qualname__)
print(isinstance(Square(2), ABC), issubclass(Square, Shape), isinstance(1, ABC), Shape.__name__)

class Meta(metaclass=ABCMeta):
    @classmethod
    @abstractmethod
    def make(cls): ...
    @staticmethod
    @abstractmethod
    def helper(): ...
class Made(Meta):
    @classmethod
    def make(cls):
        return cls()
    helper = staticmethod(lambda: 4)
try:
    Meta()
except TypeError as error:
    print(error)
print(type(Made.make()).__name__, Made.helper())

class Plain:
    @abstractmethod
    def ignored(self): ...
print(type(Plain()).__name__)

class Error(Exception, ABC):
    @abstractmethod
    def code(self): ...
print(repr(Error("x")))
try:
    raise Error("raised")
except Error as error:
    print("caught", error)

@dataclass
class Point(ABC):
    x: int
    @abstractmethod
    def norm(self): ...
@dataclass
class Point2(Point):
    y: int = 0
    def norm(self):
        return abs(self.x) + abs(self.y)
try:
    Point(1)
except TypeError as error:
    print(error)
print(Point2(3, -4), Point2(3, -4).norm())

class Base(abc.ABC):
    @abc.abstractmethod
    def one(self): ...
    @abc.abstractmethod
    def two(self): ...
    @abc.abstractmethod
    def three(self): ...
class Mid(Base):
    def two(self): return 2
class Low(Mid):
    one = None
for cls in (Base, Mid, Low):
    try:
        cls()
    except TypeError as error:
        print(error)
class Override(Base):
    def one(self): return 1
    def two(self): return 2
    def three(self): return 3
total = 0
for i in range(5000):
    total += Override().three()
print(total)


import functools
from contextlib import contextmanager


def passing(function):
    @functools.wraps(function)
    def wrapper(*args):
        return function(*args)
    return wrapper


class Wrapped(ABC):
    @passing
    @abstractmethod
    def one(self): ...
    @functools.lru_cache
    @abstractmethod
    def two(self): ...
    @contextmanager
    @abstractmethod
    def three(self):
        yield


def attempts(count):
    failed = 0
    for _ in range(count):
        try:
            Wrapped()
        except TypeError as error:
            message = str(error)
            failed += 1
    return failed, message


print(attempts(3000))

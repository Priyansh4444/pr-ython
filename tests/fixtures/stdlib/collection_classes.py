"""Which objects and classes the classes of collections.abc count as theirs, and deriving from them."""
import collections.abc
from collections import Counter, OrderedDict, defaultdict, deque, namedtuple
from collections.abc import (Iterable, Iterator, Generator, Reversible, Sized, Container, Collection, Callable,
    Hashable, Sequence, MutableSequence, Mapping, MutableMapping, Set, MutableSet, MappingView, KeysView,
    ItemsView, ValuesView, Buffer, Awaitable, AsyncIterable)
from dataclasses import dataclass
from pathlib import Path
import re

names = [Iterable, Iterator, Generator, Reversible, Sized, Container, Collection, Callable, Hashable, Sequence,
    MutableSequence, Mapping, MutableMapping, Set, MutableSet, MappingView, KeysView, ItemsView, ValuesView, Buffer,
    Awaitable, AsyncIterable]
def gen():
    yield 1
class Plain:
    pass
class WithIter:
    def __iter__(self):
        return iter([1])
class WithLen:
    def __len__(self):
        return 0
class Coll:
    def __len__(self): return 0
    def __iter__(self): return iter([])
    def __contains__(self, item): return False
class Eq:
    def __eq__(self, other): return True
class NotIter:
    __iter__ = None
class Call:
    def __call__(self): return 1
@dataclass
class Data:
    x: int = 0
@dataclass(eq=False)
class Frozen:
    x: int = 0
Pair = namedtuple("Pair", "a b")
d = {"a": 1}
values = [1, 1.5, True, None, "s", b"b", (1,), [1], d, {1}, frozenset(), range(3), bytearray(b"x"), deque(),
    Counter(), OrderedDict(), defaultdict(int), iter([1]), gen(), (x for x in []), iter("ab"), zip(), map(str, []),
    enumerate([]), reversed([1]), d.keys(), d.values(), d.items(), Plain(), WithIter(), WithLen(), Coll(), Eq(), NotIter(),
    Call(), Data(), Frozen(), Pair(1, 2), len, print, Plain, int, lambda: 1, ValueError("x"), Path("p"),
    re.compile("x"), collections.abc]
for index, value in enumerate(values):
    print(index, "".join("1" if isinstance(value, name) else "." for name in names))
for cls in [int, str, list, dict, set, frozenset, tuple, bytes, range, object, Plain, WithIter, Coll, Call, Eq, NotIter, Data, Frozen]:
    print(cls.__name__, "".join("1" if issubclass(cls, name) else "." for name in names if name is not Hashable))
print(Iterable, Mapping.__name__, Mapping.__module__, Mapping.__qualname__, issubclass(Sequence, Iterable), issubclass(Mapping, Sequence))
print(isinstance([], (Mapping, Sequence)), collections.abc.Sequence is Sequence)
for name in names:
    if "View" in name.__name__:
        continue
    try:
        name()
    except TypeError as error:
        print(error)

class MyIter(Iterator):
    def __init__(self, n):
        self.n = n
    def __next__(self):
        if self.n <= 0:
            raise StopIteration
        self.n -= 1
        return self.n
print(list(MyIter(3)), isinstance(MyIter(0), Iterable), sum(MyIter(100)))
class Bad(Iterator):
    pass
try:
    Bad()
except TypeError as error:
    print(error)
class Box(Collection):
    def __init__(self, *items):
        self.items = list(items)
    def __len__(self):
        return len(self.items)
    def __iter__(self):
        return iter(self.items)
    def __contains__(self, item):
        return item in self.items
box = Box(1, 2)
print(len(box), 2 in box, list(box), isinstance(box, Sized), isinstance(box, Sequence))
def process(items: Iterable[int], f: Callable[[int], int]) -> list[int]:
    return [f(i) for i in items]
print(process([1, 2], lambda x: x * 2))

"""What operators and functions do with values of types they do not take, as tools/matrix.py found."""
import base64
import bisect
import copy
import hashlib
import heapq
import itertools
import json
import math
import os
import re
import textwrap
from collections import Counter, OrderedDict, defaultdict, deque
from functools import partial
from pathlib import Path


class Plain:
    pass


def attempt(*cases):
    for number, case in enumerate(cases):
        try:
            print(number, repr(case()))
        except Exception as error:
            print(number, type(error).__name__, error)


def change(value, index, item=None):
    """Assigns an item, or deletes it."""
    if item is None:
        del value[index]
    else:
        value[index] = item
    return value


def unpack(value):
    first, second = value
    return first, second


def replace(value, items):
    value[:] = items
    return value


ordered = OrderedDict(a=1)
views = {"a": [1]}
print("type names")
attempt(
    *(lambda value=value: value + None for value in (iter([1]), iter({1: 2}), iter({1}), iter("a"), iter("é"), iter(()), iter(b""))),
    *(lambda value=value: value + 1 for value in (reversed([1]), enumerate([]), map(len, []), zip(), itertools.chain(), iter(deque()))),
    *(lambda value=value: value[0] for value in (Path("a").exists, [].append, Counter().update)),
    *(lambda value=value: -value for value in (zip, json.dumps, len, [].append, Path().exists, Plain, int, deque(), Counter(), os.path.join)),
    *(lambda value=value: [*value] for value in (None, 1, zip, len, Plain(), ordered.keys)),
    lambda: (ordered.keys(), str(ordered.items()), repr(ordered.values())),
)
print("items")
attempt(
    *(lambda value=value: change(value, 0) for value in (None, "a", (1,), {1}, 1.5, Plain(), iter([]), iter(deque()))),
    *(lambda value=value: change(value, "x") for value in (None, "a", (1,), [1], {}, Counter(), Plain())),
    *(lambda value=value: change(value, 0, 1) for value in ("a", (1,), range(3), Plain(), [], len)),
    *(lambda value=value: unpack(value) for value in (1, [1], (1, 2, 3), {1: 2, 3: 4, 5: 6}, "abc", iter([1]), re.match("a", "a"))),
    *(lambda value=value: replace([1, 2], value) for value in (None, 3, (5, 6), "ab")),
    *(lambda value=value: [1, 2, 3][value:] for value in (None, 1.0, "a", True)),
    *(lambda value=value: "abc"[value] for value in (None, 1.0, "a", int)),
    lambda: {*[1], *None},
    lambda: {**views, **[1]},
    lambda: dict([1]),
    lambda: dict([(1, 2, 3)]),
    lambda: dict(a=1, **{"b": 2}),
)
print("operators")
attempt(
    lambda: {1: 2}.items() & {(1, 2), 3},
    lambda: sorted(views.keys() | ["b"]),
    lambda: {"a"} - views.keys(),
    lambda: {1: 2}.items() ^ {(1, 2), (3, 4)},
    lambda: views.keys() ^ {"a", "b"} == {"b"},
    lambda: {1} | [1],
    lambda: divmod("a", 1),
    lambda: divmod(1, 0),
    lambda: divmod(1.5, 0),
    lambda: 0 ** -float("inf"),
    lambda: 0 ** -1,
    lambda: [1] + (1,),
    lambda: "a" + 1,
    lambda: "a" * 1.5,
    lambda: 1 + "a",
    lambda: "a" in 1,
    lambda: 1 in "a",
    lambda: "a" in b"a",
    lambda: Path("a") / deque(),
    lambda: Path("a") / 1,
    lambda: not NotImplemented,
    lambda: [].append == [].append,
    lambda: (lambda items: items.append == items.append)([]),
)
print("formats")
attempt(
    lambda: f"{'ab':08}|{'ab':<08}|{'ab':x<08}|{-3.5:<08}|{65:05c}|{65:5c}|{-3:05}",
    lambda: "%*d|%-*d|%*d" % (5, 3, 5, 3, -5, 3) + "|",
    lambda: "%c%c%x" % (65, "b", True),
    lambda: "%c" % 1.5,
    lambda: "%x" % 1.5,
    lambda: "%d %d" % (1, "a"),
    lambda: "%(a)s" % 1,
    lambda: "%(a)s" % (1,),
    lambda: format([], "5"),
    lambda: format((), ">5"),
    lambda: format("a", "d"),
    lambda: format(1, "s"),
)
print("functions")
attempt(
    lambda: sorted([1, 2, "a"]),
    lambda: sorted(["a", 1], reverse=True),
    lambda: max(1, "a"),
    lambda: min([]),
    lambda: sum(["a"]),
    lambda: len(5),
    lambda: int([]),
    lambda: int("x"),
    lambda: float("x"),
    lambda: float([]),
    lambda: round("a"),
    lambda: ord("ab"),
    lambda: ord(1),
    lambda: abs("a"),
    lambda: reversed({1}),
    lambda: next([1]),
    lambda: iter(1),
    lambda: defaultdict(1),
    lambda: bisect.bisect([1, 2], "a"),
    lambda: heapq.heappop([]),
    lambda: math.sqrt("a"),
    lambda: math.sqrt(-1),
    lambda: math.log(0.0),
    lambda: math.factorial(-1),
    lambda: math.perm(-1),
    lambda: math.gcd(1.5),
    lambda: os.path.join(1),
    lambda: os.path.basename(None),
    lambda: os.path.exists([]),
    lambda: re.escape(1),
    lambda: re.match("a", 1),
    lambda: json.loads(Counter()),
    lambda: json.dumps({1}),
    lambda: json.dumps({(1, 2): 1}),
    lambda: textwrap.dedent(defaultdict()),
    lambda: hashlib.md5(1),
    lambda: hashlib.md5("a"),
    lambda: base64.b64encode("a"),
    lambda: base64.b64decode(1),
    lambda: partial(1),
    lambda: copy.copy(Path("a")) == Path("a"),
    lambda: deque(1),
    lambda: deque([1], -1),
    lambda: deque([1]).remove(2),
)
print("methods")
counts = Counter(a=1)
counts.update([1], a=2)
counts.subtract(b=1)
found = re.match("(?P<name>a)(c)?", "ab")
parents = Path("/usr/lib/x").parents
attempt(
    lambda: (counts, counts.update(None), parents, parents[0], parents[-1], parents[:2], len(parents), [*parents]),
    lambda: Path("/usr") in parents,
    lambda: (type(Path()) is Path, type(Path()), Path, isinstance(Path(), Path), type(Path()).__name__),
    lambda: (found.groups("-"), found.groupdict(), found.span("name"), found.start(2)),
    lambda: re.compile("a").split("bab", 1),
    lambda: "a".center(5, 1),
    lambda: "a".center(5, "ab"),
    lambda: "a".join(1),
    lambda: "a".join(["a", 1]),
    lambda: "a".split(1),
    lambda: "a".split(""),
    lambda: "a".startswith(1),
    lambda: "a".index("b"),
    lambda: b"a".startswith("a"),
    lambda: [1].index(2),
    lambda: [1].remove(2),
    lambda: [].pop(),
    lambda: [1].pop(5),
    lambda: [1].extend(None),
    lambda: {}.pop(1),
    lambda: {}.popitem(),
    lambda: {1}.remove(2),
    lambda: {1}.update(1),
    lambda: Path("a").joinpath(1),
    lambda: Path("a").with_name(""),
    lambda: Path("a").relative_to("b"),
    lambda: bytes("a", None),
    lambda: math.perm(5, None),
    lambda: list(itertools.combinations([1, 2], 2)),
)
# What these say is left to CPython, not that they fail.
for case in (
    lambda: Path("a").exists(1),
    lambda: Path("missing").samefile(),
    lambda: found.groups(1, 2),
    lambda: ValueError().with_traceback(),
    lambda: os.getcwd(1),
    lambda: "a".expandtabs(1, 2),
    lambda: math.sin(math.inf),
    lambda: os.getenv(1),
    lambda: "%*d" % ("a", 1),
    lambda: "%c" % "ab",
    lambda: OrderedDict("ab"),
    lambda: list(itertools.islice(None, -1)),
    lambda: re.sub("a", None, "b"),
    lambda: partial(int, base=2)(),
):
    try:
        print(case())
    except Exception as error:
        print(type(error).__name__)
try:
    raise ValueError from 1
except TypeError as error:
    print(error)
for spec in " ", "+", "-", " 5", " #":
    try:
        format("abc", spec)
    except ValueError as error:
        print(error)

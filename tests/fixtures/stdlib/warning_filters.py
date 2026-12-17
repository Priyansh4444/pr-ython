"""What `warnings` shows, where, and how often."""
import functools
import json
import re
import sys
import warnings
from dataclasses import dataclass, field
import warning_source


def attempt(function, *args, **kwargs):
    try:
        print(function(*args, **kwargs))
    except Exception as error:
        print(type(error).__name__, error)


class Custom(UserWarning):
    pass


class Loud(Custom):
    def __init__(self, what):
        super().__init__(what, 2)
        self.what = what

    def __str__(self):
        return "loud " + self.what


def deprecated(function):
    @functools.wraps(function)
    def wrapper(*args, **kwargs):
        warnings.warn(f"{function.__name__} is deprecated", DeprecationWarning, stacklevel=2)
        return function(*args, **kwargs)

    return wrapper


@deprecated
def old(x):
    return x + 1


def inner(level):
    warnings.warn("inner", stacklevel=level)


def outer(level):
    inner(level)


class Thing:
    def __init__(self):
        warnings.warn("making a thing", FutureWarning, stacklevel=2)

    @property
    def size(self):
        warnings.warn("size", stacklevel=2)
        return 3


warnings.warn("plain")
for i in range(3):
    warnings.warn("loop")
    warnings.warn(f"loop {i}")
    print(old(i))
print(old(1), old(2))
for level in range(-1, 6):
    outer(level)
Thing()
Thing().size
warnings.warn(
    "over several lines",
    RuntimeWarning,
)
warnings.warn("custom", Custom)
warnings.warn("text", Loud)
warnings.warn(Loud("given"))
warnings.warn(Loud("given"), UserWarning)
warnings.warn("two\nlines")
warnings.warn("")
for category in [PendingDeprecationWarning, ImportWarning, ResourceWarning, SyntaxWarning, UnicodeWarning, BytesWarning, EncodingWarning]:
    warnings.warn("category", category)
warnings.warn("by name", category=DeprecationWarning, stacklevel=1)
warning_source.old()
warning_source.here()
warning_source.loud()
warning_source.loud()
attempt(warnings.warn, "x", int)
attempt(warnings.warn, "x", "text")
attempt(warnings.warn, "x", 3)
attempt(warnings.warn, "x", ValueError)
attempt(warnings.warn, "x", Thing)
attempt(warnings.simplefilter, "loud")
attempt(warnings.filterwarnings, "loud")
attempt(warnings.filterwarnings, "ignore", 3)
attempt(warnings.filterwarnings, "ignore", module=3)
attempt(warnings.filterwarnings, "ignore", lineno=-1)

with warnings.catch_warnings(record=True) as caught:
    warnings.simplefilter("always")
    warnings.warn("first")
    warnings.warn("second", Custom)
    old(1)
    outer(2)
    warning_source.here()
    re.sub("a", "b", "aaa", 1)
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        warnings.warn("ignored")
    warnings.warn(Loud("third"))
    with warnings.catch_warnings(record=True) as more:
        warnings.warn("in the other")
for w in caught + more:
    print(w.message, w.category, w.category.__name__, w.filename.split("/")[-1], w.lineno, w.module, w.line, w.file, w.source, isinstance(w.message, Warning), issubclass(w.category, UserWarning), w.message.args)
print(len(caught), str(caught[0]) == repr(caught[0])[16:-1], repr(caught[0].message))
print(str(caught[0]).split("filename")[0], caught == [], bool(more))
warnings.warn("after")
print(warnings.catch_warnings(), warnings.catch_warnings(record=True))

with warnings.catch_warnings(action="ignore"):
    warnings.warn("not shown")
with warnings.catch_warnings(action="error", category=Custom):
    warnings.warn("shown")
    attempt(warnings.warn, "raised", Custom)
    attempt(warnings.warn, "raised", Loud)
    attempt(warnings.warn, Loud("raised as given"))
    try:
        warnings.warn("caught by its class", Custom)
    except UserWarning as error:
        print(repr(error), error.args)

warnings.filterwarnings("ignore", message="noisy .*")
warnings.filterwarnings("ignore", message=".*middle")
warnings.filterwarnings("error", "boom", RuntimeWarning)
warnings.warn("noisy one"); warnings.warn("NOISY two"); warnings.warn("quite noisy one"); warnings.warn("in the middle")
attempt(warnings.warn, "boom!", RuntimeWarning)
warnings.warn("boom!", FutureWarning)
warnings.filterwarnings("ignore", module="warning_s")
warning_source.loud(); warnings.warn("main")
warnings.filterwarnings("error", module="__main__$", category=SyntaxWarning)
attempt(warnings.warn, "syntax", SyntaxWarning)

def repeated():
    for i in range(3):
        warnings.warn("repeated", Custom)
    warnings.warn("repeated", Custom)

for action in ["default", "always", "all", "module", "once", "ignore", "error"]:
    print(action, flush=True)
    sys.stderr.write(action + "\n")
    with warnings.catch_warnings():
        warnings.simplefilter(action, Custom)
        attempt(repeated)
        attempt(repeated)
        warnings.simplefilter("default", BytesWarning, append=True)
        attempt(repeated)
warnings.simplefilter("ignore", lineno=1)
warnings.warn("line")
with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    print(re.sub("a", "b", "aaa", 2), re.split("a", "bab", 1), old(3))
print(re.sub("a", "b", "aaa", 2))
warnings.filterwarnings("error", category=DeprecationWarning)
attempt(re.sub, "a", "b", "aaa", 2)
attempt(old, 1)
warnings.resetwarnings()
attempt(old, 1)
warnings.warn("again", PendingDeprecationWarning)
warnings.simplefilter("ignore")
warnings.warn("silence")


def once():
    warnings.warn("once", stacklevel=2)


warnings.simplefilter("once")
for i in range(2):
    once()
    warnings.warn("once")
    warnings.warn("once", FutureWarning)
once()
warnings.simplefilter("module")
once()
once()
warnings.warn("once", stacklevel=9)
warnings.warn("once", stacklevel=8)


def outermost():
    def middle():
        inner(3)

    middle()


def hot(count):
    total = 0
    for i in range(count):
        total += i
        if i == count - 1:
            inner(2)
    return total


warnings.simplefilter("default")
for i in range(2000):
    outermost()
print(hot(100000), hot(5))
warnings.simplefilter("always", UserWarning)
with open(__file__) as source:
    print(len(source.readline()))
inner(1)


def recorded():
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        warnings.warn("inside")
        yield len(caught)
        warnings.warn("again")
        yield [str(item.message) for item in caught]


def ignoring():
    with warnings.catch_warnings():
        warnings.simplefilter("ignore")
        yield


for value in recorded():
    print(value)
    warnings.warn("goes to the list that is open")
generator = ignoring()
next(generator)
warnings.warn("ignored")
generator.close()
warnings.warn("shown again")

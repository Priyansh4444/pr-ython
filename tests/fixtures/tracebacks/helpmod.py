import json
from pathlib import Path


class Box:
    def __init__(self, value):
        self.value = int(value)

    def get(self, key):
        return {"a": 1}[key]

    def run(self, key):
        return self.get(key) + len(key)


def inner(x):
    return 1 / x


def outer(x):
    y = inner(x)
    return y


def nested(x):
    return str(inner(x)) + "x"


def alone(x):
    inner(x)


def multi(x):
    return max(
        1,
        inner(x),
    )


def read(path):
    data = json.loads((Path(path) / "setup.json").read_text())
    return data


def opened(path):
    with open(path) as f:
        return f.read()


def looped(x):
    for i in range(3):
        if inner(x - i):
            pass


def boxed(v):
    return Box(v)


def raises(x):
    if x:
        raise ValueError(f"bad {x}")


def checks(x):
    assert x == 1, "not one"


def recurse(n):
    return recurse(n - 1) if n else 1 / n


def chained(x):
    try:
        inner(x)
    except ZeroDivisionError as e:
        raise RuntimeError("wrapped") from e


def keyed(xs):
    return sorted(xs, key=inner)


def unpacked(x):
    a, b = x
    return a


def attribute(x):
    return x.nothing


def comp(xs):
    return [inner(x) for x in xs]


def gen(xs):
    return sum(inner(x) for x in xs)

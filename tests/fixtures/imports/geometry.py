"""Shapes."""
from __future__ import annotations

import math
from dataclasses import dataclass

import units

COUNT = 0
_cache: dict[int, int] = {}
print("loading", __name__, __file__.rsplit("/", 1)[-1], __doc__)


class ShapeError(ValueError):
    pass


@dataclass
class Circle:
    radius: float

    def area(self) -> float:
        return units.scale(math.pi * self.radius**2)


def squares(n):
    global COUNT
    total = 0
    for i in range(n):
        total += i * i
        COUNT += 1
    return total


def remember(n):
    if n not in _cache:
        _cache[n] = squares(n)
    return _cache[n]


def fail(x):
    if x < 0:
        raise ShapeError(f"negative: {x}")
    return units.scale(x)


def pairs(n):
    for i in range(n):
        yield i, units.scale(i)


if __name__ == "__main__":
    print("not here")

"""What programs do with modules as values, hooks for attributes, and what runs at the end."""
import atexit
import math
import sys
import types
import json as notation

print(math.modf(3.75), math.modf(-0.5), math.modf(math.inf), math.modf(-7))
for number, divisor in [(7.5, 2), (-7.5, 2), (7.5, -2), (1e300, 3), (0.0, 5)]:
    print(math.fmod(number, divisor))
for wrong in [(1, 0), (math.inf, 2)]:
    try:
        print(math.fmod(*wrong))
    except ValueError as error:
        print(error)

print(type(sys), type(notation) is types.ModuleType, isinstance(math, types.ModuleType))
print(isinstance(3, types.ModuleType))


class Watched:
    """Notes each attribute that is assigned."""

    def __init__(self):
        self.count = 0

    def __setattr__(self, name, value):
        if name != "count":
            print("set", name, value)
            super().__setattr__("count", self.count + 1)
        object.__setattr__(self, name, value)


watched = Watched()
watched.size = 4
watched.size += 1
setattr(watched, "colour", "red")
print(watched.count, watched.size, vars(watched))


@atexit.register
def last():
    print("last")


atexit.register(print, "before", "that", sep="-")
print("end")

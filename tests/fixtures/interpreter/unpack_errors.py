# What cannot be unpacked is named differently from what cannot be iterated over.
import math


class Plain:
    pass


class Listed:
    def __iter__(self):
        return iter([1, 2])


class Refuses:
    def __iter__(self):
        raise TypeError("not today")


for value in (7, None, 2.5, True, 10**30, len, Plain(), Plain, str, ..., math, ValueError(1), Listed(), Refuses()):
    for unpack in ("pair", "star", "loop", "comprehension"):
        try:
            if unpack == "pair":
                a, b = value
            elif unpack == "star":
                a, *b = value
            elif unpack == "loop":
                for a, b in [value]:
                    pass
            else:
                b = [a for a, _ in (value,)]
            print(unpack, a, b)
        except TypeError as error:
            print(unpack, error)


# How many items there are is only told of lists, tuples and dicts. Others give one too many.
class Counted:
    def __init__(self, n):
        self.i, self.n = 0, n

    def __iter__(self):
        return self

    def __next__(self):
        if self.i == self.n:
            raise StopIteration
        self.i += 1
        print("item", self.i, end=" ")
        return self.i


for value in ([1, 2, 3], (1, 2, 3), {1: 1, 2: 2, 3: 3}, "abc", b"abc", {4, 5, 6}, range(3), {1: 1, 2: 2, 3: 3}.items(), [1], "a", (), {}):
    for unpack in ("pair", "star"):
        try:
            if unpack == "pair":
                a, b = value
            else:
                a, b, *c = value
            print(unpack, a, b)
        except ValueError as error:
            print(unpack, error)

for n in (1, 2, 5):
    source = Counted(n)
    try:
        a, b = source
        print(a, b)
    except ValueError as error:
        print(error, next(source, "end"))

numbers = iter(range(10))
try:
    a, b = numbers
except ValueError as error:
    print(error, list(numbers))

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


for value in (7, None, 2.5, True, 10**30, len, Plain(), Plain, str, ..., math, ValueError(1), [].append, Listed(), Refuses()):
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

print("loading units")
FACTOR = 3


def scale(x, factor=FACTOR):
    return x * factor


def set_factor(value):
    global FACTOR
    FACTOR = value


TABLE = {name: len(name) for name in ("a", "bb", "ccc")}
total = 0
for value in range(1000):
    total += value

# Arguments are evaluated in order, once, before the callee sees its frame.
log = []


def note(x):
    log.append(x)
    return x


def three(a, b, c):
    a, b, c = c, a, b
    return a, b, c


print(three(note(1), note(2), note(3)), log)


def nested(a, b):
    return (a, b)


print(nested(nested(1, 2), nested(nested(3, 4), 5)))


def again(n, acc):
    if n == 0:
        return acc
    return again(n - 1, acc + [n])


print(again(5, []))


def deep(n):
    return 0 if n == 0 else 1 + deep(n - 1)


print(deep(800))


def unbound(a, b):
    if a:
        later = b
    return later


print(unbound(1, 2))
try:
    unbound(0, 2)
except UnboundLocalError as error:
    print(error)


def boom():
    raise KeyError("arg")


for attempt in range(3):
    try:
        three(1, boom(), 3)
    except KeyError as error:
        print(attempt, error)
print(three(1, 2, 3))

for bad in (lambda: three(1, 2), lambda: three(1, 2, 3, 4), lambda: three()):
    try:
        bad()
    except TypeError as error:
        print(type(error).__name__)


def counter(start):
    def step(by):
        nonlocal start
        start += by
        return start

    return step


step = counter(10)
print(step(1), step(step(1)), step(-3))


class Box:
    def __init__(self, v):
        self.v = v

    def plus(self, other, scale):
        self.v += other.v * scale
        return self

    def swap(self, other):
        self, other = other, self
        return self.v, other.v

    def none(self, x):
        x += 1

    @classmethod
    def make(cls, v):
        return cls(v)

    @staticmethod
    def pair(a, b):
        return b, a


box = Box(1)
print(box.plus(Box(2), 3).plus(Box.make(4), 5).v, box.swap(Box(9)), box.none(1), box.pair(1, 2))
print(Box.plus(Box(1), Box(1), 1).v)
try:
    box.plus(1)
except TypeError as error:
    print(type(error).__name__)


def redefined(a, b):
    return a - b


def change():
    global redefined
    redefined = lambda a, b: a + b
    return 10


# The function is looked up before its arguments run.
print(redefined(change(), 3), redefined(10, 3))


def tries(a, b):
    try:
        return a / b
    except ZeroDivisionError:
        return "zero"
    finally:
        log.append("finally")


print(tries(1, 0), tries(1, 2), log[-2:])

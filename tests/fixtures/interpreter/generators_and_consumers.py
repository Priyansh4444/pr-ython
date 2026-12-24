"""Generators that run together with what consumes their items, as far as a program can tell."""

import os
import tempfile


def numbers(n):
    print("start", n)
    for i in range(n):
        print("make", i)
        yield i
    print("end")
    return n * 10


def doubled(source):
    for value in source:
        yield value * 2


def chained(*parts):
    results = []
    for part in parts:
        result = yield from part
        results.append(result)
    return results


# The order of effects, and what a loop leaves behind.
for item in doubled(numbers(3)):
    print("take", item)
else:
    print("else")
for item in doubled(numbers(5)):
    if item == 2:
        continue
    print("take", item)
    if item > 3:
        break
else:
    print("never")
print(item)


def early(source):
    for item in source:
        for other in numbers(2):
            if item == other == 1:
                return item, other


print(early(numbers(4)))
print(list(chained(numbers(1), [7, 8], (x for x in "ab"), {"k": 1})))


# A generator that something else can reach goes on where it was left.
def peek(source):
    for item in source:
        print("item", item, "then", next(source, None))


peek(numbers(5))


def twice(source):
    for _ in range(2):
        for item in source:
            print("part", item)
            break


twice(numbers(5))


def rest(source):
    for item in source:
        break
    return list(source)


print(rest(numbers(3)))
shared = numbers(3)


def first(source):
    for item in source:
        return item


print(first(shared), list(shared))


def closed_over(source):
    def more():
        return next(source, "none")

    for item in source:
        print(item, more())


closed_over(numbers(4))


# Errors on either side.
def failing(n):
    for i in range(n):
        yield 10 // (2 - i)


def show(function, *args):
    try:
        print(function(*args))
    except Exception as error:
        print("  ", type(error).__name__, error)


def consume(source, wrong=None):
    total = 0
    for item in source:
        total += item
        if item == wrong:
            raise ValueError(item)
    return total


show(consume, failing(5))
show(consume, doubled(failing(5)))
show(consume, numbers(3), 1)
show(consume, doubled(numbers(3)), 2)
show(lambda: sum(x + 1 for x in failing(4)))
show(lambda: [1 // x for x in numbers(2)])
show(lambda: [1 // x for x in doubled(y - 1 for y in numbers(3))])
show(lambda: sum("ab" for _ in numbers(2)))
show(lambda: dict(numbers(2)))
show(lambda: max(numbers(0)))


def stopping():
    yield 1
    raise StopIteration("early")


show(lambda: list(stopping()))
show(lambda: next(x for x in stopping() if x > 1))


# The handler in a generator never sees an error of the loop that consumes it.
def careful(items):
    for item in items:
        try:
            yield 100 // item
        except ZeroDivisionError:
            yield "zero"
        except ValueError:
            yield "wrong"


for item in careful([50, 0, 25]):
    print(item)
try:
    for item in careful([50, 0, 25]):
        if item == "zero":
            raise ValueError("from the loop")
except ValueError as error:
    print(error, error.__context__)


def reraise():
    try:
        raise KeyError("inner")
    except KeyError:
        yield 1
        yield 2


for item in reraise():
    try:
        raise RuntimeError
    except RuntimeError as error:
        print(item, repr(error.__context__))
try:
    raise OSError("outer")
except OSError:
    try:
        for item in reraise():
            raise RuntimeError
    except RuntimeError as error:
        print(repr(error.__context__))


# A file that a generator reads is closed once the loop leaves it.
with tempfile.TemporaryDirectory() as folder:
    path = os.path.join(folder, "lines.txt")
    with open(path, "w") as file:
        file.write("a\nb\nc\n")
    opened = []

    def lines(path):
        with open(path) as handle:
            opened.append(handle)
            for line in handle:
                yield line.strip()

    for line in lines(path):
        print(line, opened[-1].closed)
        break
    print(opened[-1].closed)
    print("".join(lines(path)), any(line == "b" for line in lines(path)), opened[-1].closed)


# Builtins, comprehensions and unpacking.
print(sum(numbers(3)), max(numbers(3)), min(doubled(numbers(2))), sorted(doubled(numbers(2)), reverse=True))
print(any(x == 1 for x in numbers(4)), all(x < 1 for x in numbers(4)))
print({x: y for x in numbers(2) for y in numbers(x)}, {x % 2 for x in doubled(numbers(3))})
print([(x, y) for x in numbers(2) for y in doubled(numbers(2)) if x != y])
print([a + b for a, b in ((x, x + 1) for x in numbers(2))])
print(dict((str(x), x) for x in numbers(2)), tuple(numbers(2)), [*numbers(2), *numbers(1)])
head, *tail = numbers(3)
print(head, tail)
print(sum((0.1 for _ in range(10)), 1), sum(x / 2 for x in numbers(2)))


def pairs():
    yield 1, 2
    yield 3, 4, 5


show(lambda: [a for a, b in pairs()])


# Generators that call themselves, deeper than the loops may nest natively.
def walk(tree):
    if isinstance(tree, list):
        for branch in tree:
            yield from walk(branch)
    else:
        yield tree


deep = [0]
for i in range(1, 200):
    deep = [i, deep, i]
print(sum(walk(deep)), len(list(walk(deep))))


def nested(n):
    if n:
        for item in nested(n - 1):
            yield item + 1
    yield 0


print(list(nested(150))[:3], sum(nested(150)))


def countdown(n):
    for item in doubled(iter([n])):
        return 0 if n == 0 else 1 + countdown(n - 1)


print(countdown(150))


# What a generator is sent is None, whoever drives it.
def echoes():
    got = yield 1
    print("got", got)
    got = yield 2
    print("got", got)


for item in echoes():
    print(item)
print(list(echoes()))


class Tree:
    def __init__(self, value, *children):
        self.value, self.children = value, children

    def __iter__(self):
        yield self.value
        for child in self.children:
            yield from child


tree = Tree(1, Tree(2, Tree(3)), Tree(4))
print(list(tree), sum(tree), [value for value in tree if value % 2])


# The generator runs again for each loop over it while it is being consumed elsewhere.
running = []


def reentrant():
    for i in range(2):
        yield i
        try:
            next(running[0])
        except ValueError as error:
            print(error)


running.append(reentrant())
for item in running[0]:
    print(item)

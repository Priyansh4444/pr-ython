"""Generator functions: where they stop, go on, end and fail."""

import itertools


def outcome(call):
    try:
        return call()
    except Exception as error:
        return type(error).__name__, str(error), repr(error.__cause__), repr(error.__context__)


def nested(n):
    i = 0
    while i < n:
        if i % 2:
            yield i
        elif i == 4:
            yield "four"
        else:
            for k in range(2):
                yield i, k
                if i == 6:
                    break
            else:
                yield "else"
        i += 1
    else:
        yield "done"
    return "returned"


def delegating():
    result = yield from nested(8)
    print("result", result)
    sent = yield
    print("sent", sent)
    yield from [1, 2]
    yield from "ab"
    yield from {"k": 1}


print(list(delegating()))

steps = nested(1)
print(next(steps), next(steps), next(steps), next(steps))
for _ in range(2):
    try:
        next(steps)
    except StopIteration as error:
        print(repr(error), error.value, error.args)
print(next(steps, "default"))


def pair():
    return 1, 2
    yield


try:
    next(pair())
except StopIteration as error:
    print(error.args)


def handling():
    try:
        yield 1
        yield int("x")
    except ValueError as error:
        yield str(error)
        try:
            raise
        except ValueError as again:
            yield again is error
    else:
        yield "no"
    try:
        yield 5
    except (KeyError, TypeError):
        yield 7
    else:
        yield 6
    try:
        yield 8
        raise KeyError(9)
    except KeyError:
        yield 10
        raise


items = handling()
print([next(items) for _ in range(6)])
print(outcome(lambda: next(items)))


def stopping():
    yield 1
    raise StopIteration(3)


print(outcome(lambda: list(stopping())))
print(outcome(lambda: list(next(iter([])) for _ in [1])))


def tree(node):
    if isinstance(node, list):
        for child in node:
            yield from tree(child)
    else:
        yield node


print(list(tree([1, [2, [3, [4]], 5]])), sum(tree([1, [2]])), sorted(tree([3, 1])), max(tree([1, 9, 2])))


def deep(n):
    if n:
        yield from deep(n - 1)
    yield n


print(sum(deep(300)))


class Numbers:
    def __init__(self, values):
        self.values = values

    def __iter__(self):
        for value in self.values:
            yield value * 2

    def shifted(self):
        count = len(self.values)
        yield from (count + value for value in self.values)


print(list(Numbers([1, 2])), [*Numbers((3,))], list(Numbers([5]).shifted()), dict(zip(Numbers([1]), Numbers([2]))))


def fibonacci():
    a, b = 0, 1
    while True:
        yield a
        a, b = b, a + b


print(list(itertools.islice(fibonacci(), 10)), 3 in fibonacci(), any(x > 5 for x in fibonacci()))
for number in fibonacci():
    if number > 50:
        break
print(number)
for i, (x, y) in enumerate(zip(fibonacci(), nested(3))):
    print(i, x, y)


def lines(path):
    with open(path) as first, open(path) as second:
        for line in first:
            yield line.strip(), first.closed
            break
        yield second.readline()
    yield first.closed, second.closed


print(list(lines(__file__)))


def running():
    yield next(itself)


itself = running()
print(outcome(lambda: next(itself)))


def closures():
    functions = []
    for i in range(3):
        functions.append(lambda: i)
        yield functions[-1]()
    yield [function() for function in functions]


print(list(closures()))


def once():
    yield 1


print(iter(itself) is itself, bool(itself))
for wrong in [
    lambda: once() + 1,
    lambda: once()[0],
    lambda: -once(),
    lambda: once()(),
    lambda: len(once()),
    lambda: "x" + once(),
    lambda: ",".join(once()),
    lambda: iter([]) + 1,
    lambda: len(zip([])),
]:
    print(outcome(wrong))

# Every way through the statements around a `yield`.
import os
import tempfile


def flow(n):
    for i in range(n):
        if i == 1:
            yield "one"
            continue
        elif i == 4:
            yield "four"
            break
        while i:
            i -= 1
            if i % 2:
                yield i
            else:
                yield from (i, -i)
                continue
            if i > 50:
                break
        else:
            yield "else", i
        yield "after"
    else:
        yield "never"
    yield "end"


print(list(flow(6)))
print(list(flow(3)))


def handled(items):
    for x in items:
        try:
            yield 10 // x
        except ZeroDivisionError as e:
            yield str(e)
            try:
                yield from [1, {}[x]]
            except KeyError as inner:
                yield type(inner.__context__).__name__
                if x:
                    raise
        except TypeError:
            yield "type"
            break
        else:
            yield "fine"
            if x == 5:
                return x
    return "over"


def outer(items):
    result = yield from handled(items)
    yield "got", result


print(list(outer([1, 0, 2, 5, 3])))
print(list(outer([1, "a", 3])))
print(list(outer([])))


def fails(n):
    try:
        for i in range(n):
            while True:
                yield i
                if i == 2:
                    raise ValueError("two")
                break
    except KeyError:
        yield "wrong"


got = []
try:
    for v in fails(5):
        got.append(v)
except ValueError as e:
    print(got, e)


def ends():
    try:
        yield 1
        next(iter(()))
    except StopIteration:
        yield "caught"
    next(iter(()))


got = []
try:
    for v in ends():
        got.append(v)
except RuntimeError as e:
    print(got, e, type(e.__cause__).__name__)


with tempfile.TemporaryDirectory() as folder:
    path = os.path.join(folder, "lines")
    with open(path, "w") as f:
        f.write("a\nb\n\nc\n")

    def lines(path, stop):
        with open(path) as a, open(path) as b:
            for x in a:
                if x == stop:
                    return
                y = b.readline()
                yield x.strip() + y.strip()
            yield a.closed, b.closed

    print(list(lines(path, "c\n")), list(lines(path, "z")))

    def missing(path):
        try:
            with open(path) as a, open(path + "no") as b:
                yield a, b
        except FileNotFoundError:
            yield a.closed

    print(list(missing(path)))



def tree(d):
    if d:
        yield from tree(d - 1)
        yield d
        yield from tree(d - 1)


print(sum(tree(10)), list(tree(3)))


def nothing():
    if False:
        yield
    for _ in ():
        yield
    while False:
        yield


print(list(nothing()))


def interleaved(a, b):
    a, b = iter(a), iter(b)
    while True:
        try:
            yield next(a)
            yield next(b)
        except StopIteration:
            return


print(list(interleaved("abc", "xy")), list(interleaved("ab", "xyz")))
g = flow(3)
print(next(g), next(g), sum(1 for _ in g), next(g, None), next(g, "gone"))

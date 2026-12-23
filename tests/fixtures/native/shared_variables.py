"""Compiled loops over variables that comprehensions, lambdas and inner functions share."""


def table(a, b):
    size = len(a)
    rows = [[0] * (len(b) + 1) for _ in range(size + 1)]
    for i in range(1, size + 1):
        for j in range(1, len(b) + 1):
            if a[i - 1] == b[j - 1]:
                rows[i][j] = rows[i - 1][j - 1] + 1
            else:
                rows[i][j] = max(rows[i - 1][j], rows[i][j - 1])
    return max(rows[k][-1] for k in range(size)), size


print(table("abcab" * 12, "bacca" * 12))


def read_by_a_closure(count):
    """The function sees what the loop has come to whenever it is called."""
    total, seen = 0, []
    show = lambda: seen.append((total, step))
    for step in range(count):
        total += step * 2
        if step % 97 == 0:
            show()
    show()
    return seen, [total + n for n in range(2)]


print(read_by_a_closure(500))


def assigned_by_a_closure(count):
    total = 0

    def reset():
        nonlocal total
        total = -5

    for step in range(count):
        total += step
        if step % 100 == 0:
            reset()
    return total


print(assigned_by_a_closure(451))


def changes_type(count):
    total = 0

    def reset():
        nonlocal total
        total = "text" if total else 0.5

    for step in range(count):
        if step == 300:
            reset()
        if step < 300:
            total += step
    return total


print(changes_type(500))


def walrus(count):
    last = 0
    for step in range(count):
        last += 1
        if step % 100 == 50:
            parts = [last := last * 2 % 1000 for _ in range(3)]
    return last, parts


print(walrus(500))


def two_deep(count):
    total = 0

    def outer():
        def inner():
            nonlocal total
            total += 1000

        inner()

    for step in range(count):
        total += 1
        if step == 250:
            outer()
    return total


print(two_deep(400))


def lists(count):
    items, keep = [1, 2, 3], {}
    count_items = lambda: len(items)
    for step in range(count):
        items[step % 3] += step
        keep[step % 5] = step
        if step % 200 == 0:
            items = items + [step]
            items.append(count_items())
    return items, [keep[k] for k in keep], sorted(keep, key=lambda k: -keep[k])


print(lists(500))


def unbound(count):
    for step in range(count):
        if step == 300:
            late = step
        if step > 300:
            late += 1
    return (lambda: late)(), [late for _ in range(1)]


print(unbound(600))
try:
    print(unbound(200))
except NameError as error:
    print(type(error).__name__)


def generator(count):
    total = 0
    for step in range(count):
        total += step
        if step % 150 == 149:
            yield total, sum(total for _ in range(2))
    yield total


print(list(generator(500)))


def shadows(count):
    out = []
    for step in range(count):
        square = step * step
        if step % 180 == 0:
            out.append(lambda: square + step)
    return [f() for f in out]


print(shadows(400))

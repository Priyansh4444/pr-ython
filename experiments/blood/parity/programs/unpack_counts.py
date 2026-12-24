# Unpacking the wrong number of items, from registers and from every kind of sequence.
def two(v):
    a, b = v
    return a, b


def loop(rows):
    n = 0
    for a, b in rows:
        n += a * b
    return n


def nested(v):
    (a, b), c = v
    return a, b, c


def attempt(f, v):
    try:
        return f(v)
    except (ValueError, TypeError) as e:
        return type(e).__name__, str(e)


for v in [(1, 2), (1, 2, 3), (1,), (), [1, 2], [1, 2, 3], [], "ab", "abc", range(2), range(3), 5, None]:
    print(repr(v), attempt(two, v))
for rows in [[(1, 2), (3, 4)], [(1, 2), (3, 4, 5)], [(1, 2), (3,)], [[1, 2], [3, 4, 5]], [(1, 2), 7]]:
    print(rows, attempt(loop, rows))
for v in [((1, 2), 3), ((1, 2, 3), 4), ((1, 2), 3, 4), (1, 2)]:
    print(v, attempt(nested, v))

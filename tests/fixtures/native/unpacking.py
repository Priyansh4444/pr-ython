"""Loops over enumerate, zip, tuples and dicts that are long enough to be compiled, and what makes
compiled code leave them in the middle."""
N = 5000
ints = list(range(N))
floats = [i * 0.5 for i in ints]
fixed = tuple(range(N))
pairs = [(i, i * 0.25) for i in ints]
squares = {i: i * i for i in ints}
words = {str(i): i % 91 for i in ints}


def attempt(label, run, *args):
    try:
        print(label, run(*args))
    except Exception as error:
        print(label, type(error).__name__, error)


def store(xs, out):
    for i, x in enumerate(xs):
        out[i] = x * 2 + i
    return i, x, out[:3], out[-3:]


def started(xs, start):
    total = 0
    for i, x in enumerate(xs, start):
        total += i * x
    return i, x, total


def dot(a, b):
    total = 0
    for x, y in zip(a, b):
        total += x * y
    else:
        total -= 1
    return x, y, total


def stops(a, b, limit):
    for n, (x, y) in enumerate(zip(a, b), start=1):
        if x + y > limit:
            break
        if n % 3:
            continue
        last = n
    else:
        last = -1
    return n, x, y, last


def returns(a, b):
    for x, (i, y) in zip(a, enumerate(b)):
        if x == 4321:
            return i, y
    return None


def of_pairs(items):
    total = 0
    for x, y in items:
        total += x - y
    return x, y, total


def of_items(d):
    total, best, name = 0, -1, None
    for k, v in d.items():
        total += v
        if v > best:
            best = v
            name = k
    return k, v, total, best, name


def of_keys(d):
    total = 0
    for k in d:
        total += k & 15
    return k, total


def of_values(d):
    total = 0
    for v in d.values():
        total ^= v
    return v, total


def of_one(items):
    total = 0
    for x in items:
        total += x
    return x, total


def twice(a, b):
    total = 0
    for x, x in zip(a, b):
        total += x
    for [i, x] in enumerate(a):
        total -= x
    return i, x, total


for step in range(6):
    print(store(fixed, [0] * N), store(ints, [0] * N), started(ints, step), started(floats, start=-step))
    print(dot(ints, ints), dot(ints, floats), dot(floats, fixed), dot(range(step, 9999), ints))
    print(dot(range(9000, 0, -2), fixed), dot(range(-N, 5 * N, 3), range(N)), twice(ints, fixed))
    print(stops(ints, floats, 6000.0 + step), stops(ints, fixed, 10**9), returns(ints, floats), returns([1], ints))
    print(of_pairs(pairs), of_items(squares), of_items(words), of_keys(squares), of_values(words), of_one(fixed))

# Lengths that differ, with the longer side first or second.
for a, b in ((1500, 4000), (4000, 1500), (2500, 2500), (0, 3000), (3000, 1)):
    attempt("uneven", dot, ints[:a], ints[:b])
    attempt("strict", lambda: [x + y for x, y in zip(ints[:a], ints[:b], strict=a != b and False)][-3:])


# Items that are not what the ends suggest: the interpreter goes on from the one that differs.
def shifting(xs):
    seen = []
    for i, x in enumerate(xs):
        if x is None or x == 2.5 or x == 10**30 or x is True:
            seen.append((i, x))
        else:
            total = i * x
    return seen, i, x, total


def mixed_sum(a, b):
    total = 0
    for i, (x, y) in enumerate(zip(a, b)):
        total += x * y + i
    return i, x, y, total


for odd in (None, 2.5, 10**30, True, 7):
    for at in (0, 1, 1200, 3210, N - 1):
        changed = list(ints)
        changed[at] = odd
        attempt("shifting", shifting, changed)
        attempt("mixed", mixed_sum, ints, changed)
        attempt("mixed", mixed_sum, changed, floats)
        attempt("tuple", of_one, tuple(changed))
        attempt("values", of_values, dict(zip(ints, changed)))
        attempt("pairs", of_pairs, list(zip(changed, ints)))
broken = list(pairs)
broken[3000] = (1, 2, 3)
attempt("too many", of_pairs, broken)
broken[3000] = 7
attempt("not iterable", of_pairs, broken)
broken[3000] = [8, 9]
attempt("a list", of_pairs, broken)


# Lists that grow and shrink under the loop.
def grows(xs, limit):
    for i, x in enumerate(xs):
        if len(xs) < limit:
            xs.append(x + 1)
    return i, x, len(xs)


def shrinks(xs, ys):
    n = 0
    for x, y in zip(xs, ys):
        if y % 2:
            xs.pop()
        n += 1
    return n, x, y, len(xs)


for _ in range(3):
    print(grows([1] * 1500, 4000), shrinks(list(ints), ints), shrinks(list(ints), range(3000)))


def changes_size(d, at):
    n = 0
    for k, v in d.items():
        n += v
        if n == at:
            d[-1] = 1
    return n, k, v


def changes_value(d):
    for k, v in d.items():
        d[k] = v + 1
        last = v
    return k, v, last, sum(d.values())


for _ in range(2):
    attempt("same size", changes_size, dict.fromkeys(ints, 1), -1)
    for at in (1, 1500, 3000, N - 1, N):
        attempt("new size", changes_size, dict.fromkeys(ints, 1), at)
    attempt("new values", changes_value, dict(squares))


# Iterators that something else can advance, or that are the same one twice.
def aliased(xs):
    it = iter(xs)
    total = 0
    for x, y in zip(it, it):
        total += x * y
    return x, y, total, next(it, None)


def shared(xs, ys):
    it, seen = iter(xs), 0
    for i, x in enumerate(it):
        seen += x
        if i == 1234:
            break
    rest = next(it)
    for x, y in zip(it, ys):
        seen -= y
    return i, x, y, rest, seen, next(it, None)


def named(xs):
    pairs, total = enumerate(xs, 10), 0
    for i, x in pairs:
        total += i
        if i % 1000 == 0:
            i, x = next(pairs)
            total -= x
    return i, x, total, next(pairs, None)


for _ in range(3):
    print(aliased(ints), shared(ints, ints[:2000]), shared(ints, ints), named(ints), named(fixed))


# The count passes 64 bits.
def counts(xs, start):
    n = 0
    for i, x in enumerate(xs, start):
        n += x
    return i, n


for _ in range(2):
    print(counts(ints, 2**63 - 1 - N), counts(ints, 2**63 - N), counts(ints, -2**63))


# Errors in the middle of an iteration.
def divides(xs, ys):
    n = 0
    for i, (x, y) in enumerate(zip(xs, ys)):
        n += x // (y - 4000)
    return n


def leaves(xs, ys, seen):
    try:
        for x, y in zip(xs, ys):
            seen[0] = x
            seen[1] += 1 // (y - 3000)
    finally:
        seen.append((x, y))


for _ in range(2):
    attempt("divides", divides, ints, ints)
    seen = [0, 0]
    attempt("leaves", leaves, floats, ints, seen)
    print(seen)


# Nested loops: each holds the sequence it started with.
def nested(xs, ys, d, rounds):
    total = 0
    for r in range(rounds):
        for i, x in enumerate(xs, r):
            total += i * x
        for x, y in zip(xs, ys):
            if y > r:
                break
            total -= x * y
        else:
            total += 1
        for k, v in d.items():
            total += k * v
        for n, v in enumerate(d.values()):
            total ^= n + v
        for k in d:
            total += k
        for a, (b, c) in zip(range(r % 7), enumerate(range(5, 0, -1))):
            total += a * b - c
        if r % 100 == 99:
            xs = xs + [r]
            ys = list(d)
    return total, i, x, y, k, v, n, a, b, c


print(nested([5, 9, 2, 7], [1, 2, 3], {1: 2, 3: 4}, 1500), nested([5], [1], {1: 2}, 1100))
bonus = (3, 1, 4, 1, 5)
total = 0
for r in range(1500):
    for i, b in enumerate(bonus):
        total += i * b
    for i, (name, count) in enumerate(words.items()):
        if i > 3:
            break
        total += count
print(total, r, i, b, name, count)


# At module level the targets are globals.
total = 0
for i, x in enumerate(floats):
    total += i * x
    if i % 1000 == 0:
        print(i, x, total)
for key, value in words.items():
    if value == 90:
        total += 1
        last = key
print(total, i, x, key, value, last)
for c in "a text that is long enough " * 100:
    if c == "x":
        total += 1
print(total, c)


# A loop variable can be what compiled code would call.
def hides(xs):
    total = 0
    for i, abs in enumerate(xs):
        total += i
    return total, abs


print(hides(ints))
for i, abs in enumerate(ints):
    total += i
print(abs)
del abs
for i, len in enumerate(list(words)):
    try:
        total += len(words)
    except TypeError:
        total += 1
del len
print(total, len(words))


# Nothing to go over, after the loop was compiled.
def empty(a, b):
    x = y = None
    for x, y in zip(a, b):
        pass
    else:
        y = "end"
    return x, y


print(empty(ints, ints), empty([], ints), empty(ints, ()), of_items({"k": 5}), started([3], 5))


# Lists and strings that the loop reads by position, after they have changed places.
def swaps(n):
    a, b, total = [1, 2], [3, 4], 0
    for _ in range(n):
        a[0] += 1
        a, b = b, a
        total += a[0] % 11
    return total, a, b


def swaps_items(n):
    pair, x, y, total = ([1], [2]), [0], [0], 0
    for _ in range(n):
        x, y = pair
        x[0] += 1
        total += x[0] - y[0]
        y, x = pair
        total += 3 * x[0] + y[0]
    return total, pair


def swaps_strings(n):
    s, t, total = "abc", "xyz", 0
    for k in range(n):
        if s[k % 3] == "a":
            total += k
        s, t = t, s
    return total, s, t


def next_row(n):
    old, new = [0.0] * 5, [1.0, 0.0, 0.0, 0.0, 2.0]
    for _ in range(n):
        for i in range(1, 4):
            new[i] = (old[i - 1] + old[i + 1]) / 2 + 0.125
        old, new = new, old
    return old, new


print(swaps(4000), swaps_items(4000), swaps_strings(4000), next_row(1500))

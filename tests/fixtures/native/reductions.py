# sum, any, all, min and max of generator expressions inside hot loops and hot functions.
CARDS = tuple(range(1, 14))
HALVES = (0.5, 0.25, 0.125, 1e16, 1.0, -1e16, 0.1, 0.2, 0.3)
SPECIAL = (1.0, float("inf"), 2.0)
FLAGS = (True, False, True, True)
DROPS = (3, -7, 12, -7, 5)


def g(x, c):
    return x + c


def squares(n):
    return sum(i * i for i in range(n))


def stepped(a, b, s):
    return sum(i for i in range(a, b, s))


def evens(n):
    return sum(i for i in range(n) if i % 2 == 0)


def first_big(n, limit):
    return any(i * i > limit for i in range(n))


def all_small(n, limit):
    return all(i < limit for i in range(n))


def lowest(a, b):
    return min(i * 7 % 11 for i in range(a, b))


def highest(a, b):
    return max(i * 7 % 11 - 5.5 for i in range(a, b))


def count_true(n):
    return sum(i % 3 == 0 for i in range(n))


def weighted(n, scale, shift):
    base = n * scale
    while base > 100:
        base = base - 37
    return sum((i + shift) * base for i in range(n)) + max(i - shift for i in range(n + 1))


def with_lambda(n, k):
    f = lambda x: x + k
    return sum(i * k for i in range(n)) + f(1)


def inverse_total(n):
    return sum(100 // (i - 5) for i in range(n))


t = 0.0
for i in range(3000):
    t += sum(0.5 * g(i, c) for c in CARDS)
print(t)

totals = []
for i in range(4000):
    total = sum(h * i for h in HALVES)
    totals.append(total)
print(totals[0], totals[1], totals[3999], sum(totals))

acc = 0
for i in range(300):
    acc += squares(i) + stepped(i, -i, -3) + evens(i) + count_true(i)
    acc += first_big(i, 1000) + all_small(i, 150)
print(acc)

mixed = 0
for i in range(300):
    mixed += weighted(i % 17, 3, i % 5) + with_lambda(i % 11, 2)
print(mixed)

lows = 0
highs = 0.0
for i in range(300):
    lows += lowest(i, i + 5)
    highs += highest(i, i + 9)
print(lows, highs)

flags = 0
for i in range(5000):
    flags += sum(f for f in FLAGS) + any(f and i % 2 == 1 for f in FLAGS) + all(c > i % 14 for c in CARDS)
print(flags)

for i in range(3000):
    special = sum(x * i for x in SPECIAL)
    drop = max(d * i for d in DROPS) - min(d * i for d in DROPS)
print(special, drop)

values = [3, 1, 4, 1, 5, 9, 2, 6]
seen = 0
for i in range(4000):
    seen += sum(v * i for v in values) + max(v for v in values) + any(v > 8 for v in values)
    if i % 100 == 0:
        values.append(i % 7)
print(seen, len(values))

empty_hits = 0
for i in range(300):
    try:
        lowest(i, i)
    except ValueError as error:
        empty_hits += 1
        message = str(error)
print(empty_hits, message)

for i in range(300):
    try:
        highest(i, i - 1)
    except ValueError as error:
        message = str(error)
print(message)

caught = 0
for i in range(300):
    try:
        caught += inverse_total(i % 9)
    except ZeroDivisionError as error:
        message = str(error)
print(caught, message)

for i in range(300):
    try:
        stepped(0, i, 0)
    except ValueError as error:
        message = str(error)
print(message)

nested = 0
for i in range(300):
    nested += sum(sum(j for j in range(k)) for k in range(i % 6))
print(nested)

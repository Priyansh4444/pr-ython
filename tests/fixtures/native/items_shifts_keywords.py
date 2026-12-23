"""Tuples assigned to items, shifts, math on ints, literals in loops and keyword arguments."""
import math


def attempt(function, *args):
    try:
        print(function.__name__, function(*args))
    except Exception as error:
        print(function.__name__, type(error).__name__, error)


# ------------------------------------------------------------------ items of lists
values = list(range(300, 0, -1))
for end in range(len(values), 0, -1):
    for i in range(end - 1):
        if values[i] > values[i + 1]:
            values[i], values[i + 1] = values[i + 1], values[i]
print(values[:5], values[-5:])

row, last = [0] * 50, 0
for step in range(400):
    last, row[step % 50] = row[step % 50], last + step
print(row, last)

# An earlier target is an index of a later one, and both lists can be the same.
order = [3, 0, 2, 1, 4]
same, at = order, 0
for step in range(500):
    at, order[at] = order[at], same[(at + 1) % 5]
    order[0], same[0] = step % 5, (step + 1) % 5
print(order, at, same is order)

mixed = [0.5] * 10
for i in range(500):
    mixed[i % 10], mixed[-1 - i % 10] = mixed[-1 - i % 10] + 1, i / 2
print(mixed)

for wrong in (0, 1):
    data, x = [0] * 200, -1
    try:
        for i in range(300):
            if wrong:
                x, data[i] = i, i * 2
            else:
                data[i], x = i * 2, i
    except IndexError as error:
        print(error, i, x, data[-1], sum(data))

grid = [[i * j for j in range(9)] for i in range(9)]
for step in range(400):
    a, b = step % 9, step * 7 % 9
    grid[a][b], grid[b][a] = grid[b][a] + 1, grid[a][b]
print(grid)

names = ["a", "bb", "c"]
for step in range(300):
    names[step % 3], names[(step + 1) % 3] = names[(step + 1) % 3], names[step % 3]
print(names)

kinds = [1, 2, 3, 4]
for step in range(300):
    kinds[step % 4], kinds[(step + 1) % 4] = kinds[(step + 1) % 4], kinds[step % 4]
    if step == 200:
        kinds[2] = "text"
print(kinds)

# ------------------------------------------------------------------ shifts
bits = []
for n in (0, 1, -1, 5, -5, 2**31, -(2**31), 2**61, 2**62, -(2**62), 2**63 - 1, -(2**63)):
    for by in (0, 1, 2, 31, 61, 62, 63, 64, 65, 200):
        bits.append((n << by, n >> by))
print(bits)
total = 0
for i in range(2000):
    total ^= (i << 3 | i >> 2) & 0xFFFF
    total += (i << i % 70) % 1009 + (-i >> i % 70)
print(total, True << 3, 5 >> True)


def shifted(by):
    total = 0
    for i in range(300):
        total += 1 << (by - i)
    return total


attempt(shifted, 100)
attempt(shifted, 400)


# ------------------------------------------------------------------ math on ints
def rooted(low):
    total = 0.0
    for i in range(low, 400):
        total += math.sqrt(i) + math.fabs(-i) + math.floor(i) + math.ceil(True) + math.trunc(i) + math.sin(i)
    return total


attempt(rooted, 0)
attempt(rooted, -3)
large = 0.0
for i in range(300):
    large += math.sqrt(2**62 + i) + math.sqrt((1 << 53) + 1 + i)
print(large, type(math.floor(3)), type(math.fabs(3)))

# ------------------------------------------------------------------ literals
cells = {}
for x in range(20):
    for y in range(20):
        near = 0
        for dx in (-1, 0, 1):
            for dy in [-1, 0, 1]:
                if dx or dy:
                    near += (x + dx) * (y + dy) & 1
        for dx, dy in ((1, 0), (0, 1), (-1, 0), (0, -1)):
            near += dx * x - dy * y
        for scale, (add) in ((0.5, 1), (1.5, 2)):
            near += scale * add
        for kind in (1, 2.0, "x"):
            near += kind == 2
        cells[x, y] = near
print(sum(cells.values()))
rounds = 0
for i in range(300):
    for a, b in ((1, 2), (3, 4)):
        if a == 3:
            break
        rounds += a * b
    else:
        rounds -= 1000
print(rounds, a, b)


# ------------------------------------------------------------------ keywords
def area(width, height=2, *, scale=1, shift=-1):
    return width * height * scale + shift


calls = 0
for i in range(500):
    calls += area(i, height=3, scale=2) + area(height=i, width=2) + area(i, 4, shift=i) + area(width=i)
print(calls)

trace = []


def noted(value):
    trace.append(value)
    return value


for i in range(200):
    area(scale=noted(1), width=noted(2), height=noted(3))
print(trace[:3], len(trace))


def order_of(a, b):
    return a - b


state = 0
for i in range(400):
    state = order_of(b=state // 3, a=i) + order_of(i, b=state & 7)
print(state)


def many():
    return sum(area(i, 2, 3) for i in range(5))


def twice():
    for i in range(300):
        area(i, width=2)


def unknown():
    for i in range(300):
        area(i, depth=2)


def missing():
    for i in range(300):
        area(scale=i)


def deep():
    for i in range(300):
        order_of(a=i, b=1 // (i - 299))


attempt(deep)
for function in (many, twice, unknown, missing):
    try:
        function()
    except TypeError as error:
        print(function.__name__, type(error).__name__)

# ------------------------------------------------------------------ += of what is no number natively
seen, words = 0, ["a", "bb", "ccc"]
for i in range(500):
    seen += len(words[i % 3]) + bin(i).count("1")
    seen += {"a": 1}.get(words[i % 3], 0)
print(seen)
grow = 0
for i in range(300):
    grow += [i, i / 2][i > 200]
print(grow)

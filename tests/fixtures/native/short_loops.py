"""Loops of a few iterations that start thousands of times, which compile by how often they start."""


def total(xs, start):
    for x in xs:
        start += x
    return start


def lowest(row, low, high):
    for j, x in enumerate(row):
        low[j] = min(low[j], x)
        high[j] = max(high[j], x)


def neighbours(grid, r, c):
    n = 0
    for dr, dc in ((-1, 0), (1, 0), (0, -1), (0, 1)):
        if 0 <= r + dr < len(grid) and 0 <= c + dc < len(grid[0]):
            n += grid[r + dr][c + dc]
    return n


def find(xs, wanted):
    for i in range(len(xs)):
        if xs[i] == wanted:
            return i
    else:
        return -1


def leave(xs, limit):
    seen = 0
    for x in xs:
        if x > limit:
            break
        if x % 2:
            continue
        seen += x
    else:
        seen = -seen
    return seen, x


def logged(xs, log):
    for x in xs:
        log.append(x)
        log[0] += x
    return len(log)


def nested(m):
    out = []
    for i in range(3):
        row = [0, 0, 0]
        for j in range(3):
            for k in range(3):
                row[j] += m[i][k] * m[k][j]
        out.append(row)
    return out


for i in range(3000):
    assert total((1, 2, 3, i), 0) == 6 + i
print(total([1, 2, 3], 10), total((1.5, 2, True), 0), total(["b", "c"], "a"), total([[1], [2]], []), total((), 4))
print(total((2**62, 2**62, 2**62, 5), 0), total([1, 2, 3, 2.5], 1))

low, high = [99] * 3, [-99] * 3
for i in range(2000):
    lowest((i % 7, 3, -(i % 5)), low, high)
print(low, high)
lowest((1.5, -0.0, 2**70), low, high)
print(low, high)
try:
    lowest((1, 2, 3, 4), low, high)
except IndexError as e:
    print(e, low, high)
try:
    lowest((1, None, 3), low, high)
except TypeError as e:
    print(e)

grid = [[(r * c) % 4 for c in range(40)] for r in range(40)]
print(sum(neighbours(grid, r, c) for r in range(40) for c in range(40)), neighbours(grid, 0, 0), neighbours([[7]], 0, 0))
grid[3][4] = "x"
try:
    print([neighbours(grid, r, c) for r in range(5) for c in range(5)])
except TypeError as e:
    print(e)

xs = [4, 8, 15, 16, 23, 42]
print([sum(find(xs, w) for w in range(50)) for _ in range(40)][-1], find(xs, 42), find([], 1), find(["a", "b"], "b"), find([1, "b", 3], 3))
for limit in range(1500):
    last = leave(xs, limit % 50)
print(last, leave(xs, 100), leave([2, 4], 3), leave([3, 5, 7.5], 9))
try:
    leave([], 1)
except UnboundLocalError as e:
    print(type(e).__name__)

log = [0]
for i in range(900):
    logged((i, 1, 2, 3), log)
print(len(log), log[:6])
small = [0]
print(logged([1, 2, 3], small), small)

m = [[1, 2, 3], [4, 5, 6], [7, 8, 10]]
for _ in range(300):
    product = nested(m)
print(product, nested([[0.5, 1, 1.5]] * 3), nested([[2**40] * 3] * 3))

# Loops at module level see globals that calls in them change.
count = 0


def bump():
    global count
    count += 1
    return count


hits = 0
for i in range(1200):
    for j in range(4):
        hits += j
        if bump() % 1000 == 0:
            hits += 1
print(count, hits, i, j)
words = {}
for i in range(1500):
    for key in ("a", "b", "c"):
        words[key] = words.get(key, 0) + i
print(words, key)
for i in range(1200):
    for x in (i, i + 1, i + 2) if i < 1100 else ("p", "q", "r"):
        y = x * 2
    z = [x, y]
print(z)

def place(row, n, cols, diag1, diag2):
    if row == n:
        return 1
    count = 0
    for c in range(n):
        if cols[c] or diag1[row + c] or diag2[row - c + n]:
            continue
        cols[c] = diag1[row + c] = diag2[row - c + n] = True
        count += place(row + 1, n, cols, diag1, diag2)
        cols[c] = diag1[row + c] = diag2[row - c + n] = False
    return count


print([place(0, n, [False] * n, [False] * (2 * n), [False] * (2 * n + 1)) for n in range(4, 8)])
print(place(0, 7, [False] * 7, [False] * 14, [False] * 15))


def quicksort(a, lo, hi):
    if lo >= hi:
        return
    pivot = a[(lo + hi) // 2]
    i, j = lo, hi
    while i <= j:
        while a[i] < pivot:
            i += 1
        while a[j] > pivot:
            j -= 1
        if i <= j:
            a[i], a[j] = a[j], a[i]
            i += 1
            j -= 1
    quicksort(a, lo, j)
    quicksort(a, i, hi)


numbers = [(i * 7919) % 5003 for i in range(4000)]
quicksort(numbers, 0, len(numbers) - 1)
print(numbers == sorted(numbers), numbers[:5])
for size in range(60):
    some = [((i * 31) % 17) * 0.5 for i in range(size)]
    print(quicksort(some, 0, size - 1), some == sorted(some), end=" ")
print()


def total(values, start=0):
    result = start
    for value in values:
        result += value
    return result


def tally(values):
    return sum(v * 2 for v in values) + len(values)


# Another type now and then, which compiled code has to leave to the interpreter.
for i in range(3000):
    values = [i, i + 1, i + 2]
    if i % 500 == 499:
        values[1] = 2.5
    if i % 700 == 699:
        values[2] = 1 << 70
    if i % 900 == 899:
        values = []
    got = total(values) + tally(values)
    if i % 100 == 99:
        print(got, end=" ")
print()


def bump(values, at, by):
    values[at] += by
    values[0] += 1
    return values[at]


# Overflow after a change: it must not happen twice.
values = [0, 1 << 62, 5]
seen = 0
for i in range(2000):
    seen += bump(values, i % 3, 1) % 7
print(values, seen)
values = [0, (1 << 63) - 400, 5]
for i in range(2000):
    bump(values, 1 + i % 2, 1)
print(values)


def fill(values, upto):
    for i in range(upto):
        values[i] = i * i
    return upto


# An index out of range keeps what was set before it.
values = [0] * 10
for i in range(1500):
    try:
        fill(values, 8 + i % 5)
    except IndexError as error:
        if i > 1490:
            print(error, values)
    values[3] = -1
print(values)


def deep(values, n):
    values[n % 4] += 1
    if n == 0:
        return values[100]
    return deep(values, n - 1)


def outer(values):
    return deep(values, 3)


values = [0, 0, 0, 0]
for i in range(1200):
    try:
        outer(values)
    except IndexError as error:
        if i in (0, 1199):
            print(error)
print(values)


def swap(a, b, i):
    a[i], b[i] = b[i], a[i]


def shift(a, b):
    for i in range(1, len(a)):
        a[i] = b[i - 1]


# The same list twice.
values = [1, 2, 3, 4]
for i in range(1101):
    swap(values, values, i % 4)
print(values)
other = [5, 6, 7, 8]
for i in range(1101):
    swap(values, other, i % 4)
print(values, other)
shift(values, values)
for i in range(3):
    shift(values, other)
    shift(other, other)
print(values, other)


def cell(grid, r, c):
    if r < 0 or c < 0 or r >= len(grid) or c >= len(grid[0]):
        return 0
    return grid[r][c]


def around(grid, r, c):
    count = 0
    for dr in (-1, 0, 1):
        for dc in (-1, 0, 1):
            if dr or dc:
                count += cell(grid, r + dr, c + dc)
    return count


def step(old, new):
    for r in range(len(old)):
        for c in range(len(old[r])):
            n = around(old, r, c)
            new[r][c] = 1 if n == 3 or (n == 2 and old[r][c]) else 0


def life():
    grid = [[(r * 3 + c * c) % 5 % 2 for c in range(12)] for r in range(12)]
    for _ in range(40):
        new = [[0] * 12 for _ in range(12)]
        step(grid, new)
        grid = new
    return grid


print(["".join(".#"[v] for v in row) for row in life()])


def row_sum(row):
    result = 0
    for v in row:
        result += v
    return result


def rows():
    grid = [[r * c for c in range(9)] for r in range(9)]
    result = 0
    for k in range(300):
        for r in range(9):
            grid[r][k % 9] += 1
            result += row_sum(grid[r]) + row_sum(grid[-1])
        for row in grid:
            result -= row_sum(row)
    return result


print(rows())


def vowels(text):
    count = 0
    for c in text:
        if c in "aeiou":
            count += 1
    return count


def palindrome(text, i, j):
    while i < j:
        if text[i] != text[j]:
            return False
        i += 1
        j -= 1
    return True


words = ["level", "banana", "x", "", "racecar", "na\u00efve", "noon"]
print(sum(vowels(words[i % 7]) for i in range(3000)))
print(sum(palindrome(words[i % 7], 0, len(words[i % 7]) - 1) for i in range(3000)))


def solve(board, at):
    """Fills the zeros so that neighbours differ, with backtracking."""
    while at < len(board) and board[at]:
        at += 1
    if at == len(board):
        return True
    for value in range(1, 4):
        if at and board[at - 1] == value or at + 1 < len(board) and board[at + 1] == value:
            continue
        board[at] = value
        if solve(board, at + 1):
            return True
        board[at] = 0
    return False


for i in range(1200):
    board = [0] * 12
    board[i % 12] = i % 3 + 1
    board[(i * 5 + 3) % 12] = i % 2 + 1
    if solve(board, 0) != (i % 100 != 200) or i % 199 == 0:
        print(board)


# Both calls change the list; the second gives up.
def turn(values, by):
    values[0] += by
    return values[0]


values = [1]
result = 0
for i in range(2000):
    by = 1 << 62 if i == 1500 else 1
    if i > 1500:
        values[0] = i
    result += turn(values, 1) + turn(values, by)
print(values, result)

values = [1, 1]
result = [turn(values, 1) + turn(values, 1 << 62 if i == 11990 else 1) for i in range(12000)]
print(values, sum(result[:11990]), result[-3:])


def countdown(values, n):
    values[0] += 1
    return 0 if n == 0 else countdown(values, n - 1)


values = [0]
for i in range(1100):
    countdown(values, 5)
print(countdown(values, 150), values)


HUGE = (1 << 63) - 1


# The second call gives up, so what the first did to the list must be undone before both run again.
def pairs():
    values = [1, 0]
    result = 0
    for i in range(3000):
        by = HUGE if i % 1000 == 999 else 1
        result += (turn(values, 1) + turn(values, by)) % 1009
        if by > 1:
            print(values, result, end=" ")
            values[0] = i
    print(values, result)


def inner_pairs():
    values = [1, 0]
    result = 0
    for i in range(60):
        for j in range(50):
            for k in range(3):
                by = HUGE if i % 20 == 19 and j == 33 and k == 1 else 1
                result += (turn(values, 1) + turn(values, by)) % 1009
                if turn(values, 1) + turn(values, by) > HUGE:
                    print(values, result, end=" ")
                    values[0] = i
    print(values, result)


def while_pairs():
    values = [1, 0]
    result = i = 0
    while turn(values, 1) + turn(values, HUGE if i % 1000 == 999 else 1) != 7:
        i += 1
        if values[0] > HUGE:
            result += values[0] % 1009
            print(values, result, end=" ")
            values[0] = i
        if i == 4000:
            values[0] = 2
    print(values, result, i)


def keyed_pairs():
    """Statements and tests that look something up, which the interpreter can do one at a time."""
    values = [1, 0]
    counts = {0: 0, 1: 0, 2: 0}
    seen = {3, 5, 8}
    hits = 0
    for i in range(400):
        for j in range(5):
            for k in range(3):
                by = HUGE if i % 100 == 99 and j == 3 and k == 1 else 1
                counts[k] += (turn(values, 1) + turn(values, by)) % 1009
                values[0] %= 1000
                if (turn(values, 1) + turn(values, by)) % 11 in seen:
                    hits += 1
                values[0] %= 1000
                counts[turn(values, 2) % 3] = (turn(values, 1) + turn(values, by)) % 1009
                values[0] %= 1000
    print(values, counts, hits)


pairs()
inner_pairs()
keyed_pairs()
while_pairs()


# One call that gives up after it changed something.
def late(values, by):
    values[0] += 1
    values[0] *= 3
    values[0] %= 1000003
    values[1] += by
    return values[0]


def later(values, by):
    values[2] += 1
    return late(values, by) + values[2]


# A call that no loop is compiled with.
table = {"late": late, "later": later}
values = [1, 0, 0]
for i in range(6000):
    got = table["late" if i % 2 else "later"](values, HUGE if i % 1000 > 997 else 1)
    if values[1] > HUGE:
        print(values, got, end=" ")
        values[1] = 0
print(values)


# An item of another type than before, which giving up must bring back too.
def trade(values, other, by):
    before = values[0]
    values[0] = other[0]
    other[0] += 1.5
    values[1] += by
    return before


values = [1, 2]
other = [0.5, 1.5]
for i in range(6000):
    got = table.get("trade", trade)(values, other, HUGE if i % 1000 == 999 else 1)
    if i % 500 == 499:
        print(got, values[0], other[0], end=" ")
        values[1] = 2
    values[0] = i
print(values, other)


# More changes than the log has room for at first.
def many(values, by):
    for i in range(len(values) - 1):
        values[i] = values[i] * 3 % 1009 + i
    for i in range(len(values) - 1):
        values[i] -= 1
    values[-1] += by
    return values[7]


values = [*range(5000), 0]
result = 0
for i in range(1300):
    size = 5001 if i % 100 == 99 else 11
    some = values if size == 5001 else values[:11]
    some[-1] = 0
    result += table.get("many", many)(some, HUGE if i % 200 == 199 else 1) + sum(some) % 1009
    if i % 200 == 199:
        result += table.get("many", many)(some, 1)
print(sum(values), result)


def nothing(values):
    pass


def maybe(values, at):
    if values[at] > 3:
        return
    values[at] += 1


values = [0, 1, 2, 3, 4]
print([nothing(values) for _ in range(11000)][-1], [maybe(values, i % 5) for i in range(11000)][-1], values)


def flags(sieve, n):
    count = 0
    for i in range(2, n):
        if sieve[i]:
            count += 1
            for j in range(i * i, n, i):
                sieve[j] = False
    return count


print(sum(flags([True] * n, n) for n in range(1500)))


def either(value):
    return len(value) if value else -1


print([either(v) for v in ([1], "ab", [], "", [1.5, 2], "x", [[1], [2]], ["a"]) * 400][-8:])


# Many signatures, and what no code is made for.
def first(values, other=1):
    return values[0]


for value in (1, 2.5, True, "a", None, (1,), [1], {}):
    for _ in range(1100):
        got = first([value, value])
    print(got, end=" ")
print()

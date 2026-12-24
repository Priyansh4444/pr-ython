"""The interpreter takes over in the middle of nested loops and goes on exactly there."""

ODD = 0.5  # what turns up where compiled code expects an int


def through(kind, n, odd_at):
    """Goes over the same numbers in different ways, and meets something odd somewhere."""
    log = []
    total = 0
    numbers = list(range(6))
    letters = "abcdef"
    table = {i: i * 2 for i in range(6)}
    rows = [[i] for i in range(6)]
    for i in range(n):
        value = [1, 2]
        if i == odd_at:
            value[1] = ODD
        if kind == 0:
            for j in range(9, 0, -2):
                total += j
                if j == 5:
                    total += value[1]
                log.append(j) if i == odd_at else None
        elif kind == 1:
            for j in numbers:
                if j == 1:
                    continue
                if j == 4:
                    total += value[1]
                    break
                total += j
            else:
                total += 1000
        elif kind == 2:
            for at, (c, j) in enumerate(zip(letters, (7, 8, 9, 10)), 3):
                if c == "b":
                    total += value[1]
                total += at * j
            else:
                total += 1
        elif kind == 3:
            for key, held in table.items():
                total += held
                if key == 2:
                    total += value[1]
                total += key
        elif kind == 4:
            for key in table:
                for c in letters:
                    if c == "c" and key == 3:
                        total += value[1]
                    if c == "e":
                        break
                    total += key
                total += 1
        elif kind == 5:
            j = 0
            while j < 7:
                j += 1
                if j == 3:
                    total += value[1]
                    continue
                k = 0
                while True:
                    k += 1
                    if k > j:
                        break
                    if k == 2 and j == 5:
                        total += value[1]
                    total += k
                else:
                    total += 500
            else:
                total += 2
        elif kind == 6:
            for row in rows:
                for other in rows[1:4]:
                    if other[0] == 2 and row[0] == 3:
                        total += value[1]
                    total += row[0] - other[0]
                for x in (1, 2, 3):
                    if x == 2:
                        total += value[1]
                    total += x
        elif kind == 7:
            for j in numbers:
                for k in range(j):
                    if j == 3 and k == 1 and i == n - 2:
                        return total, i, j, k
                    total += value[k % 2]
    return total, log


def odd_items(n):
    """The loops themselves come across items of other types."""
    total = 0
    numbers = [1, 2, 3, 4]
    pairs = {1: 2, 3: 4}
    for i in range(n):
        if i == n - 5:
            numbers[2] = 2.5
        if i == n - 3:
            numbers[1] = True
            pairs[3] = 1.5
        for x in numbers:
            total += x
        for k, v in pairs.items():
            total += k * v
        for x, y in zip(numbers, numbers):
            total += x - y
    return total


def raising(n):
    total = 0
    zeros = [3, 2, 1, 0]
    try:
        for i in range(n):
            for j in range(4):
                total += 6 // zeros[j % (3 + (i == n - 1))]
    except ZeroDivisionError as error:
        return total, i, j, str(error)
    return total


def growing(n):
    """An int outgrows a machine word in the innermost loop."""
    big = 1
    steps = 0
    for i in range(n):
        for j in range(3):
            for _ in range(2):
                big = big * 3 if steps % 50 == 0 else big + 1
                steps += 1
    return big, steps


def changing(n):
    table = {i: i for i in range(4)}
    seen = 0
    try:
        for i in range(n):
            for key in table:
                seen += key
                if i == n - 1 and key == 2:
                    table[99] = 1
    except RuntimeError as error:
        return seen, str(error)
    return seen


def shrinking(n):
    seen = []
    for i in range(n):
        items = [[1], [2], [3], [4]]
        for item in items:
            seen.append(item[0])
            if len(items) > 2:
                items.pop()
    return len(seen), seen[-3:]


for n in (1, 5, 400):
    for kind in range(8):
        for odd_at in (-1, 0, n // 2, n - 1):
            print(kind, through(kind, n, odd_at))
    print(odd_items(n + 5), raising(n), growing(n), changing(n), shrinking(n))

total = 0
rows = [[1, 2.0], [3, 4.0]] * 3
for i in range(500):
    for row in rows:
        for at, x in enumerate(row):
            if i == 300 and at:
                row[0] += 0.5
            total += x
print(total, rows[0], i, row, at, x)

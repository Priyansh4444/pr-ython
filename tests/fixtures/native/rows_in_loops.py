# Loops that give a variable one row of a list of lists after the other.
def alias(rows, n):
    total = 0.0
    for k in range(n):
        for i in range(len(rows)):
            row = rows[i]
            total += row[0] * row[1]
            row[2] += 1.0
        for row in rows:
            total -= row[2] * 0.25
            row[1] = total % 7.0
    return total, row


print(alias([[float(i), i + 0.5, 0.0] for i in range(6)], 900))


def negative(rows, n):
    total = 0
    for k in range(n):
        row = rows[-1 - k % 3]
        total += row[k % 2] - row[-1]
    return total, row


print(negative([[1, 2], [3, 4], [5, 7]], 3000))


def beyond(rows, n):
    total = 0
    row = [0]
    try:
        for k in range(n):
            row = rows[k // 1000]
            total += row[0]
    except IndexError as error:
        return total, row, k, str(error)


print(beyond([[1], [2], [3]], 9000))


def other_kinds(rows, n):
    seen = []
    row = [0]
    for k in range(n):
        row = rows[k // 1000]
        try:
            seen.append(row[0])
        except (TypeError, IndexError) as error:
            seen.append(type(error).__name__)
    return seen[::500], row


for last in ([], (9, 8), "text", None, [1.5], ["a"], {0: 3}, [True], [10**30], [[4]]):
    print(other_kinds([[1], [2], last], 3000))


def other_kinds_in_a_loop(rows, n):
    total = 0
    for k in range(n):
        for row in rows:
            total += row[0]
    return total, row


print(other_kinds_in_a_loop([[1], [2]], 2000))
for last in ((9, 8), {0: 3}, [1.5], [True], [10**30]):
    print(other_kinds_in_a_loop([[1], [2], last], 2000))
for last in ([], None, 5):
    try:
        other_kinds_in_a_loop([[1], [2], last], 2000)
    except (TypeError, IndexError) as error:
        print(type(error).__name__, error)


def changes_kind(rows, n):
    total = 0
    for k in range(n):
        for row in rows:
            total += row[0]
        if k == 1500:
            rows[1] = (7, 7)
        if k == 1700:
            rows[0][0] = 0.5
    return total


print(changes_kind([[1], [2], [3]], 2000))


def unbound(rows, n):
    total = 0
    for k in range(n):
        for row in rows:
            total += row[0]
    try:
        return total, row[0]
    except NameError as error:
        return total, type(error).__name__, str(error)


print(unbound([[1], [2]], 2000), unbound([], 2000), unbound([[3]], 2000), unbound([[3]], 0))


def reads_too_early(rows, n):
    total = 0
    for k in range(n):
        if k >= 0:
            total += k
        if len(rows) == 0:
            total += row[0]
        for row in rows:
            total += row[0]
    return total


print(reads_too_early([[1], [2]], 2000))
try:
    print(reads_too_early([], 2000))
except NameError as error:
    print(type(error).__name__, error)


def grows(rows, n):
    total = 0
    for k in range(n):
        row = rows[k % 3]
        row.append(k)
        total += row[-1] + len(row)
        if len(row) > 20:
            row.clear()
            row.append(1)
    return total, [len(row) for row in rows]


print(grows([[1], [2], [3]], 4000))


def shared(n):
    one = [1, 2]
    rows = [one, one, [3, 4]]
    total = 0
    for k in range(n):
        a = rows[k % 3]
        b = rows[(k + 1) % 3]
        a[0] += 1
        total += b[0] - a[1]
        a, b = b, a
        b[1] = a[0] % 11
    return total, rows


print(shared(4000))


def replaced(n):
    rows = [[k, k + 1] for k in range(4)]
    total = 0
    for k in range(n):
        row = rows[k % 4]
        total += row[1]
        rows[k % 4] = [total % 5, k % 9]
        total += row[0]
    return total, rows, row


print(replaced(4000))


def whole_matrix(rows, column):
    total = 0
    for row in rows:
        for value in row:
            total += value
        total += row[column] * 2
    return total


matrix = [[i * j % 17 for j in range(8)] for i in range(3000)]
print(whole_matrix(matrix, 3), whole_matrix(matrix[:5], 1), whole_matrix([], 1))
print([whole_matrix(matrix[i : i + 40], i % 8) for i in range(0, 3000, 200)])


def numbered(rows, factors):
    total = 0
    for i, row in enumerate(rows):
        total += i * row[1]
    for row, factor in zip(rows, factors):
        total += row[0] * factor
        if total > 10**6:
            total -= 10**6
            continue
        if row[7] == 99:
            break
    return total


print(numbered(matrix, list(range(3000))), numbered(matrix[:9], range(9)))


def kept(rows, n):
    best, index = None, {}
    total = 0
    for k in range(n):
        for row in rows:
            if row[0] > total % 5:
                best = row
            index[row[0]] = row
            total += row[1]
    return best, index, total


print(kept([[1, 2], [3, 4], [5, 6]], 1500))


def captured(rows, n):
    row = rows[0]

    def last():
        return row

    total = 0
    for k in range(n):
        row = rows[k % len(rows)]
        total += row[0]
    return total, last()


print(captured([[1], [2], [3]], 3000))


def swept(rows, n):
    k = total = 0
    row = rows[0]
    while k < n:
        row = rows[k % len(rows)]
        if row[0] % 2:
            total += row[0]
        k += 1
    return total, row


print(swept([[1], [2], [3]], 3000))

rows = [[1.0, 2.0], [3.0, 4.0]]
total = 0.0
for k in range(3000):
    row = rows[k & 1]
    total += row[0] * row[1]
    for row in rows:
        row[0] = total % 3.0
print(total, row, rows)


def helper(items, at):
    return items[at] + 1


def only_calls(n):
    items = [1, 2, 3, 4]
    total = 0
    for k in range(n):
        total += helper(items, k & 3)
    for k in range(n):
        items.append(helper(items, k))
    return total, len(items), items[-1]


print(only_calls(5000))

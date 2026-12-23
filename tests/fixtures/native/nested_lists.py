"""Compiled loops that read and set the items of lists of lists and of lists of strings."""


def attempt(function, *args):
    try:
        return function(*args)
    except Exception as error:
        return f"{type(error).__name__}: {error}"


def multiply(a, b):
    size = len(a)
    result = [[0] * size for _ in range(size)]
    for i in range(size):
        for j in range(size):
            total = 0
            for k in range(size):
                total += a[i][k] * b[k][j]
            result[i][j] = total
    return result


def multiply_in_place(a, b):
    size = len(a)
    result = [[0.0] * size for _ in range(size)]
    for i in range(size):
        for k in range(size):
            for j in range(size):
                result[i][j] += a[i][k] * b[k][j]
    return result


def by_reduction(a, b):
    size = len(a)
    return [[sum(a[i][k] * b[k][j] for k in range(size)) for j in range(size)] for i in range(size)]


ints = [[(i * 7 + j * 3) % 11 - 5 for j in range(24)] for i in range(24)]
floats = [[x / 4 for x in row] for row in ints]
print(multiply(ints, ints)[3][:8])
print(multiply(ints, ints) == by_reduction(ints, ints))
print(multiply_in_place(floats, floats)[-1][-4:])
# The product outgrows a machine word on the way.
large = [[1 << 31 for _ in range(16)] for _ in range(16)]
print(multiply(large, large)[0][0], attempt(multiply, ints, floats)[2][:3])


def neighbours(grid, steps):
    height, width = len(grid), len(grid[0])
    for _ in range(steps):
        after = [[0] * width for _ in range(height)]
        for r in range(height):
            for c in range(width):
                count = 0
                for dr in (-1, 0, 1):
                    for dc in (-1, 0, 1):
                        if (dr or dc) and 0 <= r + dr < height and 0 <= c + dc < len(grid[r + dr]):
                            count += grid[r + dr][c + dc]
                after[r][c] = 1 if count == 3 or (count == 2 and grid[r][c]) else 0
        grid = after
    return grid


start = [[(r * c + r) % 3 % 2 for c in range(20)] for r in range(18)]
for row in neighbours(start, 6):
    print("".join(".#"[cell] for cell in row))


def common(a, b):
    table = [[0] * (len(b) + 1) for _ in range(len(a) + 1)]
    for i in range(1, len(a) + 1):
        for j in range(1, len(b) + 1):
            if a[i - 1] == b[j - 1]:
                table[i][j] = table[i - 1][j - 1] + 1
            else:
                table[i][j] = max(table[i - 1][j], table[i][j - 1])
    return table[-1][-1]


print(common("the quick brown fox jumps over" * 3, "a lazy dog naps under the quick fox" * 3))


def count_walls(rows, char):
    found = 0
    for r in range(len(rows)):
        for c in range(len(rows[r])):
            if rows[r][c] == char:
                found += 1
            elif rows[r][-c - 1] == char:
                found += 100
    return found


maze = ["#..#.#..", ".##..#", "", "########", "....."] * 60
print(count_walls(maze, "#"))
print(count_walls(maze + ["é#é#"] + maze, "#"))
print(count_walls(["é#é#"] + maze, "é"))


def past_the_end(rows, width):
    total = 0
    for r in range(len(rows) + 1):
        for c in range(width):
            total += rows[r][c]
    return total


print(attempt(past_the_end, ints, 24))
print(attempt(past_the_end, ints, 25))
print(attempt(past_the_end, [[1, 2], [3]] * 200, 2))
print(attempt(past_the_end, [[1, 2, 3], (4, 5, 6)] * 200, 3))
print(attempt(past_the_end, [[1, 2, 3], None] * 200, 3))
print(attempt(past_the_end, ["ab"] * 200, 2))


def mixed(rows):
    """The types change in the middle, where no sample looks."""
    total = 0
    for r in range(len(rows)):
        for c in range(len(rows[r])):
            total += rows[r][c]
            rows[r][c] = r
    return total


odd = [[1, 2, 3, 4] for _ in range(300)]
odd[150] = [1.5, True, 2, 3]
odd[160][2] = 10**30
odd[170] = (1, 2, 3)
print(attempt(mixed, odd), odd[149:152], odd[160], odd[170], odd[171])


def fill(rows, value):
    for r in range(len(rows)):
        for c in range(len(rows[r])):
            rows[r][c] = value
    return rows


print(fill([[None] * 3 for _ in range(100)], 7)[99], fill([[1] * 3 for _ in range(100)], 2.5)[50])


def shared(count):
    """All rows are one list, and it has a name of its own."""
    row = [0] * 4
    rows = [row] * 4
    for i in range(count):
        rows[i % 4][i % 3] += i
        row[3] += rows[(i + 1) % 4][0]
        if i % 50 == 0:
            row.append(i)
        if i % 70 == 0:
            rows.append([i, i, i, i])
        rows[-1][-1] -= 1
    return row, rows[-1], len(rows)


print(shared(400))


def replaced(count):
    rows = [[1, 2, 3], [4, 5, 6]]
    total = 0
    for i in range(count):
        total += rows[i & 1][i % 3]
        if i == 250:
            rows = [[10, 20, 30], [40, 50, 60]]
        if i == 300:
            rows[1] = [100, 200, 300]
        if i == 350:
            rows[0] = "abc"
    return total


print(attempt(replaced, 350), attempt(replaced, 400))


def swaps(size):
    grid = [[r * size + c for c in range(size)] for r in range(size)]
    for r in range(size):
        for c in range(r + 1, size):
            grid[r][c], grid[c][r] = grid[c][r], grid[r][c]
    for r in range(size):
        for c in range(size):
            grid[r][c] = grid[c][r] = min(grid[r][c], grid[c][r])
    return grid


print(swaps(20)[3])


class Board:
    def __init__(self, size):
        self.size = size
        self.moves = [0]

    def step(self, by):
        self.moves.append(by)
        return by


def with_methods(count):
    board, cells = Board(3), [[0] * 3 for _ in range(3)]
    for i in range(count):
        cells[i % 3][i % 2] += board.step(i)
    return cells, len(board.moves)


print(with_methods(300))

loop = [[1, 2]]
loop.append(loop)
total = 0
for i in range(300):
    total += loop[0][i % 2]
print(total)

from functools import lru_cache
from heapq import heappop, heappush

grid = ["S.#.....#.", ".##.###.#.", "....#...#.", "###.#.#...", "....#.###.", ".####.#...", "......#.#E"]
cells = {(r, c): ch for r, row in enumerate(grid) for c, ch in enumerate(row)}
start = next(k for k, v in cells.items() if v == "S")
goal = next(k for k, v in cells.items() if v == "E")


def neighbours(cell):
    r, c = cell
    around = [(r + dr, c + dc) for dr, dc in ((1, 0), (-1, 0), (0, 1), (0, -1))]
    return [there for there in around if cells.get(there, "#") != "#"]


def bfs():
    queue, seen = [(start, 0)], {start}
    for cell, steps in queue:
        if cell == goal:
            return steps
        for there in neighbours(cell):
            if there not in seen:
                seen.add(there)
                queue.append((there, steps + 1))
    return None


def dijkstra():
    heap, best = [(0, start)], {start: 0}
    while heap:
        cost, cell = heappop(heap)
        if cell == goal:
            return cost
        for there in neighbours(cell):
            step = cost + 1 + (there[0] * there[1]) % 3
            if step < best.get(there, 1 << 30):
                best[there] = step
                heappush(heap, (step, there))
    return None


@lru_cache(maxsize=None)
def ways(amount, coins):
    if amount == 0:
        return 1
    if amount < 0 or not coins:
        return 0
    return ways(amount - coins[0], coins) + ways(amount, coins[1:])


def distance(a, b):
    previous = list(range(len(b) + 1))
    for i, x in enumerate(a, 1):
        current = [i]
        for j, y in enumerate(b, 1):
            current.append(min(previous[j] + 1, current[j - 1] + 1, previous[j - 1] + (x != y)))
        previous = current
    return previous[-1]


def permute(items):
    if len(items) <= 1:
        return [items]
    return [[x] + rest for i, x in enumerate(items) for rest in permute(items[:i] + items[i + 1 :])]


for _ in range(5):
    path = bfs(), dijkstra()
print(path, ways(200, (50, 20, 10, 5, 2, 1)), distance("kitten sitting on", "sitting kitten in"), len(permute(list("abcde"))))
primes = [n for n in range(2, 600) if all(n % d for d in range(2, int(n**0.5) + 1))]
print(len(primes), primes[-1], sum(primes), {p % 10 for p in primes[4:]} == {1, 3, 7, 9})

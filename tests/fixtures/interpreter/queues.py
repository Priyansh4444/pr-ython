"""collections.deque, heapq and bisect against their C implementations: results, errors, list layouts and display."""
import copy
import heapq
from bisect import bisect, bisect_left, bisect_right, insort, insort_left
from collections import Counter, defaultdict, deque
from dataclasses import dataclass, field
from types import SimpleNamespace


def attempt(f, *args):
    try:
        return f(*args)
    except (IndexError, TypeError, ValueError, RuntimeError, AttributeError) as e:
        return f"{type(e).__name__}: {e}"


def numbers(seed, count, below):
    out = []
    for _ in range(count):
        seed = (seed * 1103515245 + 12345) % 2147483648
        out.append((seed >> 8) % below)
    return out


# Every change to a deque, with and without a limit, mirrored on a list.
for limit in (None, 0, 1, 3, 8):
    d, kinds = deque(maxlen=limit), Counter()
    draws = numbers(7 + (limit or 0), 4000, 1000)
    for n in draws:
        kind, value = n % 14, n // 14
        kinds[kind] += 1
        if kind < 3:
            d.append(value)
        elif kind < 5:
            d.appendleft(value)
        elif kind == 5:
            out = attempt(d.pop)
        elif kind == 6:
            out = attempt(d.popleft)
        elif kind == 7:
            d.rotate(value % 9 - 4)
        elif kind == 8:
            d.extend(range(value % 4))
        elif kind == 9:
            d.extendleft([value, value + 1])
        elif kind == 10:
            out = attempt(d.insert, value % 12 - 6, value)
        elif kind == 11:
            out = attempt(d.remove, value % 4)
        elif kind == 12:
            d.reverse()
        elif len(d) > 2:
            del d[value % len(d)]
            d[0] = d[-1]
    print(limit, len(d), list(d)[:12], out, kinds[3], d.maxlen, sum(d), 3 in d, d.count(3), attempt(d.index, 3))

d = deque("abc", 5)
print(d, deque(), repr(deque([1, "x", (2, None)])), str(d), f"{d}", "%s" % d, [d], {"d": d}, (d,))
print(d == deque("abc"), d == deque("abd"), d != deque("ab"), d == ["a", "b", "c"], bool(d), bool(deque()), len(d))
print(d[0], d[-1], d[True], attempt(lambda: d[5]), attempt(lambda: d["a"]), attempt(lambda: d[-4]), attempt(lambda: d[2**70]))
print(list(reversed(d)), sorted(d, reverse=True), "-".join(d), [*d, *d], dict(zip(d, range(9))), max(d), set(d) == {"a", "b", "c"})
print(d + deque("z"), d.copy(), copy.copy(d).maxlen, type(d), isinstance(d, deque), isinstance([], deque), type(d) is deque)
print(d.index("c"), d.index("b", 1), attempt(d.index, "a", 1), attempt(d.index, "a", 1, 2), attempt(d.remove, "q"))
d += "defg"
d.extend(d)
first, *rest = d
print(d, first, rest, attempt(deque, 5), attempt(deque, [], -1), attempt(deque, [], "x"), attempt(d.extend, 5))
nested = deque([[1], deque([2])])
deep, shallow = copy.deepcopy(nested), copy.copy(nested)
nested[0].append(9)
nested[1].append(8)
print(nested, deep, shallow)
print(attempt(deque(range(3), 3).insert, 0, 1), attempt(deque().popleft))
take = d.popleft
print(take(), take(), d)


def changing(step):
    d = deque([1, 2, 3])
    seen = []
    try:
        for x in d:
            seen.append(x)
            step(d, x)
    except RuntimeError as e:
        return seen, str(e)
    return seen, list(d)


def put(d, x):
    d[0] = x * 10


for step in (
    lambda d, x: d.append(x), lambda d, x: d.rotate(0), lambda d, x: d.reverse(), put, lambda d, x: x == 3 and d.pop(),
    lambda d, x: d.extend([]), lambda d, x: d.copy().clear(),
):
    print(changing(step))
it = iter(d)
print(next(it), list(it), next(it, "end"))


# What an iterable gave before it failed stays.
d = deque([0])
print(attempt(d.extend, (int(c) for c in "12x4")), d, attempt(d.extendleft, (int(c) for c in "56x8")), d)


@dataclass
class Job:
    name: str
    after: deque = field(default_factory=deque)

    def __lt__(self, other):
        return len(self.name) < len(other.name)


jobs = deque([Job("build"), Job("test", deque(["build"]))])
print(jobs, jobs[1].after == deque(["build"]))
groups = defaultdict(deque)
for n in range(7):
    groups[n % 3].appendleft(n)
print(dict(groups))

# A breadth-first search and a sliding window, the usual reasons for a deque.
grid = ["..#....", ".##.##.", "....#..", ".##...#", "...#..."]
queue, distance = deque([(0, 0)]), {(0, 0): 0}
while queue:
    r, c = queue.popleft()
    for dr, dc in ((1, 0), (0, 1), (-1, 0), (0, -1)):
        spot = r + dr, c + dc
        if 0 <= spot[0] < 5 and 0 <= spot[1] < 7 and grid[spot[0]][spot[1]] == "." and spot not in distance:
            distance[spot] = distance[r, c] + 1
            queue.append(spot)
print(distance[4, 6], len(distance))
window, means = deque(maxlen=4), []
for n in numbers(3, 12, 50):
    window.append(n)
    means.append(sum(window) / len(window))
print(means)

# Heaps: the whole list after each step.
for make in (int, float, str, lambda n: (n % 5, n), lambda n: (n % 3, str(n)), lambda n: [n % 4, n], lambda n: n if n % 2 else n / 2):
    heap, trace = [], []
    for n in numbers(11, 60, 40):
        if n % 4:
            heapq.heappush(heap, make(n))
        elif heap:
            trace.append(heapq.heappop(heap) if n % 8 else heapq.heapreplace(heap, make(n)))
        trace.append(heapq.heappushpop(heap, make(n)))
    print(heap, trace[-5:])
    items = [make(n) for n in numbers(5, 45, 30)]
    heapq.heapify(items)
    print(items, [heapq.heappop(items) for _ in range(12)], items)
many = [(n % 7, n) for n in numbers(9, 3000, 5000)]
heapq.heapify(many)
print(many[:20], many[2000:2010])
big = list(numbers(21, 3000, 10000))
heapq.heapify(big)
print(big[:20], sum(i * n for i, n in enumerate(big)))
heap = []
for job in map(Job, ("compile", "lint", "test", "ab", "deploy", "x")):
    heapq.heappush(heap, (len(job.name) % 2, -len(job.name), job.name, job))
print([heapq.heappop(heap)[2] for _ in range(6)])
heap = [Job(n) for n in ("aaaa", "bb", "cccccc", "d", "eee")]
heapq.heapify(heap)
print([job.name for job in heap], heapq.heappop(heap).name)
heap = [1, 5, 3]
print(attempt(heapq.heappop, []), attempt(heapq.heapreplace, [], 1), attempt(heapq.heappush, heap, "a"), heap)
print(heapq.heappushpop([], 4), attempt(heapq.heapify, ["a", 1, "b"]))

words = "the quick brown fox jumps over the lazy dog".split()
sizes = {w: len(w) for w in words}
for n in (-1, 0, 1, 2, 5, 99):
    print(n, heapq.nlargest(n, words), heapq.nsmallest(n, words, key=len), heapq.nlargest(n, sizes.items(), key=lambda kv: kv[1]))
print(heapq.nsmallest(3, (n * n % 17 for n in range(20))), heapq.nlargest(2, sizes, sizes.get))

# Bisection.
row = sorted(numbers(13, 40, 30))
for x in (-1, 0, 7, 7.5, 29, 30, True):
    print(bisect(row, x), bisect_left(row, x), bisect_right(row, x, 5), bisect_left(row, x, 3, 20), bisect(tuple(row), x, hi=10))
for x in numbers(17, 12, 35):
    insort(row, x)
    insort_left(row, float(x))
print(row)
table = [("a", 1), ("b", 3), ("c", 3), ("d", 8)]
print(bisect(table, 3, key=lambda r: r[1]), bisect_left(table, 3, key=lambda r: r[1]), bisect(table, ("b", 3)), bisect_left(range(1000), 50, key=lambda n: n * n))
insort(table, ("e", 3), key=lambda r: r[1])
insort_left(table, ("f", 3), key=lambda r: r[1])
print(table, attempt(bisect, [1, 2], "a"), attempt(bisect_left, [1, 2], "a"), bisect([], 1), bisect([1, 2, 3], 2, 3, 1))


# Equality decides which part of two tuples is compared, also when a class defines it.
class Version:
    def __init__(self, key, label):
        self.key, self.label = key, label

    def __eq__(self, other):
        return self.key == other.key

    def __lt__(self, other):
        return self.label < other.label

    def __repr__(self):
        return f"v{self.label}"


a, b = Version(1, "a"), Version(1, "b")
print((1, a) < (1, b), (1, a, 5) < (1, b, 4), [a, 3] < [b, 2], sorted([(1, a, 5), (1, b, 4)])[0][2], max((1, a, 5), (1, b, 4))[2])

# What library objects hold is shown the way it shows itself.
views = {1: a, "b": [b]}
print(views.values(), views.items(), [views.keys()], SimpleNamespace(a=a, b=[b]), deque([a, (b,)], 3))

# Library objects that compare by content.
old, new = {1: 2, 3: [4]}, {3: [4], 1: 2}
print(old.items() == new.items(), old.keys() == {1, 3}, {1, 3} == new.keys(), old.keys() == frozenset([1]), old.values() == new.values())
print({1: 2}.items() == {(1, 2)}, {1: 2}.items() != {1: 3}.items(), old.keys() == [1, 3], set(old) == new.keys())
print(SimpleNamespace(a=1, b=[2]) == SimpleNamespace(b=[2], a=1), SimpleNamespace(a=1) != SimpleNamespace(a=2), SimpleNamespace() == {})

# Sums and extremes of every container that is read in place.
for values in ([3, 1, 2], [0.1] * 10, [1, 0.5, True], ["b", "a"], [True, 2], [2**63, -1], [float("nan"), 1.0], [1.0, float("nan")], []):
    table = dict(enumerate(values))
    for box in (values, tuple(values), deque(values), table.values(), dict.fromkeys(values), dict.fromkeys(values).keys()):
        print(attempt(sum, box), attempt(max, box), attempt(min, box), attempt(sum, box, 0.5), end="; ")
    print(list(table.values()), sorted(table.values(), key=str))

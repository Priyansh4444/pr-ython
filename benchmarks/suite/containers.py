# %% list_append_index
values = []
for i in range(300_000):
    values.append(i * 2)
print(sum(values[i] for i in range(0, len(values), 3)))
# %% comprehensions
rows = [[i * j for j in range(30)] for i in range(5_000)]
print(len([x for row in rows for x in row if x % 3 == 0]), len({x % 1000 for row in rows for x in row}))
# %% sort_with_key
words = [f"{i * 7919 % 100_003}-{i % 17}" for i in range(100_000)]
words.sort(key=lambda word: (word.split("-")[1], int(word.split("-")[0])))
print(words[0], words[-1])
# %% sort_plain
import random
random.seed(3)
values = [random.random() for _ in range(200_000)]
print(sorted(values)[:2], sorted(values, reverse=True)[0], min(values), max(values))
# %% dict_count
counts = {}
for i in range(400_000):
    key = i * 31 % 5_003
    counts[key] = counts.get(key, 0) + 1
print(len(counts), max(counts.values()))
# %% dict_of_lists
from collections import defaultdict
groups = defaultdict(list)
for i in range(200_000):
    groups[f"k{i % 997}"].append(i)
print(sum(len(v) for k, v in groups.items() if k.endswith("7")))
# %% counter
from collections import Counter
text = "the quick brown fox jumps over the lazy dog and the cat " * 15_000
words = Counter(text.split())
print(words.most_common(3), Counter(text).most_common(2))
# %% sets
a = set(range(0, 200_000, 2))
b = set(range(0, 200_000, 3))
print(len(a & b), len(a | b), len(a - b), len(a ^ b), sum(1 for i in range(100_000) if i in a))
# %% deque_and_heap
from collections import deque
import heapq
queue = deque(range(1_000))
for i in range(150_000):
    queue.append(queue.popleft() + 1)
heap = []
for i in range(60_000):
    heapq.heappush(heap, i * 7919 % 65_537)
print(sum(queue), sum(heapq.heappop(heap) for _ in range(60_000)))
# %% tuples_and_zip
a, b = list(range(150_000)), list(range(150_000, 300_000))
total = 0
for i, (x, y) in enumerate(zip(a, b)):
    total += x * y % 11 + i
print(total, dict(zip(a, b))[77])
# %% slices
values = list(range(1_000))
total = 0
for i in range(50_000):
    total += len(values[i % 900 : i % 900 + 50]) + values[-1 - i % 5]
print(total, values[::-7][:3])
# %% itertools
import itertools
print(sum(1 for _ in itertools.combinations(range(60), 4)), sum(a * b for a, b in itertools.product(range(300), repeat=2)))
print([(k, len(list(g))) for k, g in itertools.groupby(sorted(i % 5 for i in range(50_000)))])
# %% graph_search
from collections import deque
size = 200
queue, seen = deque([(0, 0, 0)]), {(0, 0)}
while queue:
    x, y, steps = queue.popleft()
    for dx, dy in ((1, 0), (0, 1), (-1, 0), (0, -1)):
        spot = (x + dx, y + dy)
        if 0 <= spot[0] < size and 0 <= spot[1] < size and spot not in seen and (spot[0] * spot[1]) % 5 != 4:
            seen.add(spot)
            queue.append((*spot, steps + 1))
print(len(seen), steps)
# %% list_insert_pop_front
values = list(range(20_000))
for i in range(10_000):
    values.insert(0, values.pop())
    values.pop(0)
print(len(values), values[:2])

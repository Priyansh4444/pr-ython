"""What fills a collection sees what is in it already, and an error leaves that there."""
from collections import Counter, deque

def broken(pairs=False):
    for i in range(2):
        yield (i, i) if pairs else i
    raise ValueError("no more")

def attempt(method, *args):
    try:
        method(*args)
    except (TypeError, ValueError) as error:
        print(type(error).__name__, end=" ")

seen = [1]
seen.extend(x for x in [1, 2, 2, 3] if x not in seen)
seen += (x for x in (3, 4, 4) if x not in seen)
seen.extend(map(lambda _: len(seen), "ab"))
print(seen)
numbers, counts, sizes, queue = set(), Counter(), {}, deque()
numbers.update(len(numbers) for _ in range(3))
counts.update(len(counts) for _ in range(3))
sizes.update((key, len(sizes)) for key in "abc")
queue.extend(len(queue) for _ in range(3))
print(numbers, counts, sizes, queue)
items, members, tally, line = [], set(), Counter(), deque()
for add in (items.extend, members.update, tally.update, line.extend):
    attempt(add, broken())
print(items, members, tally, line)
table, left = {}, {0, 1, 2}
attempt(table.update, broken(True))
attempt(left.difference_update, broken())
attempt(table.update, [(5, 5), (6, 6, 6)])
print(table, left)
grown = []
try:
    grown += broken()
except ValueError:
    print(grown)

class Pair:
    def __iter__(self):
        return iter((1, 2))

both = [0]
both.extend(Pair())
both += Pair()
both.extend(both)
print(both)

def loop():
    out = []
    for i in range(300):
        out.extend(x for x in range(i % 5) if x not in out)
        out += (x for x in "ab")
    return len(out), out[:12]

print(loop())

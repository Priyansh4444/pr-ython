# A missing method raises before its arguments are evaluated; calls whose result is dropped;
# counters whose counts do not all compare.
from collections import Counter, defaultdict


def run():
    e = {1: 2}
    d = {}
    x, y = 1, 2.5
    caught = []
    for i in range(300):
        try:
            e.setdefault(x, []).append(d[y])
        except (KeyError, AttributeError) as error:
            caught.append(type(error).__name__)
        try:
            e[x].append(d[y])
        except (KeyError, AttributeError) as error:
            caught.append(type(error).__name__)
    print(Counter(caught))
    groups = defaultdict(list)
    for i in range(500):
        groups[i % 7].append(i)
        e.setdefault(i % 3 + 10, []).append(i)
    print(sum(map(len, groups.values())), sorted(e))


out = []


def f(x):
    return x


def g(x, y=2):
    out.append(x * y)


def loop(n):
    total = 0
    for i in range(n):
        f(i)
        g(i)
        total += i
    return total


print(loop(5000), len(out), sum(out))

c = Counter()
for i in range(3000):
    c["k"] = None
    c[i % 50] += i
print(c)
print(Counter({"a": 3, "b": 1, "c": 3, "d": (1, 2)}))
lists = Counter()
for i in range(400):
    lists[i % 7] = [i]
print(lists, Counter(a=[1, "x"], b=[1], c=[1, "y"]), Counter(a=None, b=2, c="z"))
print(Counter({"a": 2.5, "b": 1, "c": True, "d": 2}).most_common())

# set.pop() and dict.popitem() whose result is dropped, in loops long enough to be compiled.
from collections import Counter, OrderedDict, defaultdict


def drain(store, take):
    steps = 0
    while store:
        if take == "pop":
            store.pop()
        else:
            store.popitem()
        steps += 1
    return steps


def drain_set(store):
    steps = 0
    while store:
        store.pop()
        steps += 1
    return steps


def drain_dict(store):
    steps = 0
    while len(store) > 3:
        store.popitem()
        steps += 1
    return steps, store


def too_many(store, n):
    taken = 0
    try:
        for _ in range(n):
            store.pop()
            taken += 1
    except (KeyError, IndexError) as error:
        return taken, repr(error)
    return taken


def too_many_items(store, n):
    taken = 0
    for _ in range(n):
        try:
            store.popitem()
            taken += 1
        except KeyError as error:
            return taken, repr(error), error.args
    return taken


print(drain_set(set(range(3000))), drain(set(range(3000)), "pop"), drain(list("ab" * 2000), "pop"))
for kind in (dict, OrderedDict, Counter):
    print(drain_dict(kind((i, i * 2) for i in range(2500))))
print(drain_dict(defaultdict(list, {str(i): [i] for i in range(2500)})))
print(too_many(set(range(2600)), 4000), too_many(list(range(2600)), 4000), too_many([None] * 2600, 4000))
print(too_many_items({i: i for i in range(2600)}, 4000), too_many_items(OrderedDict(a=1), 4000))


def refill(n):
    seen, d = set(), {}
    for i in range(n):
        seen.add(i)
        d[i] = i
        if i % 3 == 0:
            seen.pop()
            d.popitem()
    return sorted(seen)[:5], len(seen), len(d), list(d)[-3:]


print(refill(5000))


def walk(d):
    try:
        for k in d:
            d.popitem()
    except RuntimeError as error:
        return repr(error), len(d)


print(walk({i: i for i in range(3000)}))


def choose(size):
    o = OrderedDict((i, str(i)) for i in range(size))
    print(o.popitem(last=False), o.popitem(False), o.popitem(), o.popitem(last=True), o.popitem(0), o.popitem(1))
    o.move_to_end(5)
    o.move_to_end(True + 5, last=True)
    o.move_to_end(6)
    print(list(o)[:4], list(o)[-3:], len(o), o[5], o[6])
    for bad in (-1, 'x'):
        try:
            o.move_to_end(bad)
        except KeyError as error:
            print(repr(error))
    while o:
        o.popitem(last=len(o) % 3 == 0)
    for last in (True, False):
        try:
            o.popitem(last=last)
        except KeyError as error:
            print(repr(error))


choose(12)
choose(3000)


class Cache:
    def __init__(self, size):
        self.size = size
        self.held = OrderedDict()
        self.hits = 0

    def get(self, key):
        if key in self.held:
            self.held.move_to_end(key)
            self.hits += 1
            return self.held[key]
        self.held[key] = value = key * key
        if len(self.held) > self.size:
            self.held.popitem(last=False)
        return value


cache = Cache(100)
print(sum(cache.get(i * i % 257) for i in range(20000)), cache.hits, list(cache.held)[:5])


# Loops over a list from its end, which may change meanwhile.
def backwards(items, n, change):
    seen = []
    it = reversed(items)
    for k in it:
        seen.append(k)
        if len(seen) == n:
            change(items)
    items.extend([9] * 10)
    return len(seen), seen[:2], seen[-2:], next(it, "end"), len(items)


def nothing(items):
    pass


def clear(items):
    items.clear()


def halve(items):
    del items[len(items) // 2 :]


def lengthen(items):
    items.extend(range(50))


def mixed(items):
    items[5] = "text"


for change in (nothing, clear, halve, lengthen, mixed):
    print(backwards(list(range(3000)), 1000, change), backwards([(i, str(i)) for i in range(3000)], 2500, change))
d = {i: i for i in range(3000)}
for k in reversed(list(d)):
    if k % 3:
        del d[k]
print(len(d), list(d)[:3])
total = 0
for i, (a, b) in enumerate(reversed([(i, i * 0.5) for i in range(3000)])):
    total += i * a - b
for a, b in zip(reversed(list(range(2000))), range(1500)):
    total += a ^ b
print(total)

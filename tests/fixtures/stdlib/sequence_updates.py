"""Consumers that walk a string, bytes or range one item at a time."""
from collections import Counter, deque

TEXT = "the quick brown fox jumps over the lazy dog and the cat"
WIDE = "téxt²東京\u0301" + TEXT
EMPTY = ""


def show_counter(source):
    counted = Counter(source)
    print(len(counted), counted.most_common(4), sum(counted.values()))
    extra = Counter()
    extra.update(source)
    extra.subtract(source[:3] if source else source)
    print(sorted(extra.items())[:6], extra["missing"])


for source in [TEXT, WIDE, EMPTY, TEXT.encode(), bytes(range(64)), range(0), range(20), range(20, 0, -3), range(-5, 8, 2)]:
    show_counter(source)

print(Counter(TEXT)["e"], Counter(TEXT) is not Counter(TEXT))
print(list(TEXT)[0] is list(TEXT)[0], TEXT[1] is TEXT[1])
print(list(TEXT)[0] is next(iter(Counter(TEXT))), list(TEXT)[0] is deque(TEXT)[0])

for source in [TEXT, WIDE, EMPTY, TEXT.encode(), range(12), range(12, 0, -2)]:
    made = set(source)
    frozen = frozenset(source)
    print(len(made), len(frozen), sorted(made, key=repr)[:5], made == set(frozen))
    updated = set("xyz")
    updated.update(source)
    print(len(updated), "x" in updated)
    print(sorted(made.intersection(source), key=repr)[:4], sorted(made.difference(source), key=repr)[:4])
    print(sorted(made.symmetric_difference(source), key=repr)[:4], made.issubset(source), made.issuperset(EMPTY))
    print(made.isdisjoint("QQQ"), made.union(source) == made)

for source in [TEXT, WIDE, EMPTY, range(9), TEXT.encode()]:
    items = deque(source)
    print(len(items), items[0] if items else None, items[-1] if items else None)
    items.extend(source)
    items.extendleft(source[:2] if source else source)
    print(len(items), items[0] if items else None)

print(Counter(ch for ch in TEXT).most_common(2), Counter(TEXT * 3).most_common(2))

# Unhashable items still fail the same way, after the items before them.
broken = Counter()
try:
    broken.update(["ok", ["no"]])
except TypeError as error:
    print("counter", type(error).__name__, dict(broken))
made = set()
try:
    made.update(["ok", ["no"]])
except TypeError as error:
    print("set", type(error).__name__, made)
items = deque()
items.extend(["ok", ["no"]])
print("deque", list(items))

print(Counter({"a": 2, "b": 1}).most_common(), Counter(a=2, b=1)["a"])
print(sorted(set(["b", "a", "b"])), sorted(frozenset("aba")))

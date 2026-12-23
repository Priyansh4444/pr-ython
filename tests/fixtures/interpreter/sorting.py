import random

random.seed(11)
texts = ["", "a", "a\0", "ab", "abcdefgh", "abcdefgh\0", "abcdefghi", "abcdefgi", "é", "日本", "\U0001f600", "z" * 9]
numbers = [0, -1, 1, 2**62, -(2**62), 2**63 - 1, -(2**63), 255, 256]
floats = [0.0, -0.0, 1.5, -1.5, 1e300, -1e300, float("inf"), float("-inf"), 5e-324, -5e-324]
pools = [texts, numbers, floats, [(t, n) for t in texts for n in numbers], [(f, t) for f in floats for t in texts]]
pools.append([(n, (t, f)) for n in numbers[:3] for t in texts[:4] for f in floats[:4]])
for pool in pools:
    for size in (0, 1, 2, 7, 40, 300):
        items = [random.choice(pool) for _ in range(size)]
        for reverse in (False, True):
            ordered = sorted(items, reverse=reverse)
            print(hash(tuple(map(repr, ordered))) == hash(tuple(map(repr, sorted(items, reverse=reverse)))), ordered[:9])
            tagged = sorted(enumerate(items), key=lambda pair: pair[1], reverse=reverse)
            print([at for at, _ in tagged][:40])
            by_part = sorted(enumerate(items), key=lambda pair: (len(repr(pair[1])), pair[1]), reverse=reverse)
            print([at for at, _ in by_part][:40])

print(sorted([(1, 2), (1,), (), (0, 5, 6)]), sorted([True, 0, 2, False]), sorted([1, 0.5, 2**70, -1.5]))
print(sorted([[2, "b"], [2, "a"], [1, "z"]]), sorted([(None, 1), (None, 1)]), sorted([("a", None), ("b", None)]))
words = "the quick brown fox jumps over the lazy dog and the cat".split()
print(sorted(words, key=len), sorted(words, key=str.lower, reverse=True), sorted(set(words)))
for bad in ([1, "a"], [(1, "a"), (1, 2)], [None, None]):
    try:
        print(sorted(bad))
    except TypeError as error:
        print(type(error).__name__)

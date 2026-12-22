# The order of the results of set operations, for sets that grew, shrank and have wide hashes.
import random

rng = random.Random(5)
pools = [range(40), range(-30, 30), [n * 2**33 + 1 for n in range(40)], [n / 4 for n in range(60)], [(n, -n) for n in range(30)]]
for round in range(120):
    a, b = (set(rng.sample(list(pool), rng.randrange(len(pool)))) for pool in rng.choices(pools, k=2))
    if round % 2:
        for item in list(a)[: len(a) // 2]:
            a.discard(item)
    print(a | b, a & b, a - b, a ^ b, sep="\n")
    c = set(a)
    c -= b
    d = set(b)
    d ^= a
    e = set(a)
    e &= b
    e |= d
    print(c, d, e, a <= a | b, a.isdisjoint(b), frozenset(a) & b, sep="\n")

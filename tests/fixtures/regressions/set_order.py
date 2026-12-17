"""The order of a set is that of its table, which every operation changes in its own way."""

import random


def number(choose):
    kind = choose.randrange(6)
    if kind == 0:
        return choose.randrange(40)
    if kind == 1:
        return choose.choice([-1, -2, (1 << 61) - 1, (1 << 61) - 2, -(1 << 63), choose.randrange(1 << 40) << choose.randrange(40)])
    if kind == 2:
        return choose.choice([0.5, 0.25, -0.0, 1e300, 5e-324, float("inf"), float("-inf"), choose.random()])
    if kind == 3:
        return choose.choice([None, True, False, (), (1,), (None, 2.5), ((1, 2), 3), (-1, -1)])
    return choose.randrange(1 << 12) * 8


def check(seed):
    choose = random.Random(seed)
    some = lambda most: [number(choose) for _ in range(choose.randrange(most))]
    a, b = set(some(40)), set(dict.fromkeys(some(9)))
    for _ in range(30):
        step = choose.randrange(16)
        if step == 0:
            a |= b
        elif step == 1:
            a -= b
        elif step == 2:
            a ^= b
        elif step == 3:
            a &= b
        elif step == 4:
            a, b = b, a | b
        elif step == 5:
            a, b = a - b, b & a
        elif step == 6:
            a = a ^ b
        elif step == 7:
            for item in some(60):
                a.add(item)
        elif step == 8:
            for item in some(60):
                a.discard(item)
        elif step == 9:
            while len(a) > 10:
                print(a.pop(), end=" ")
        elif step == 10:
            b = b.union(some(9), a, range(choose.randrange(20)))
        elif step == 11:
            a.difference_update(some(9), dict.fromkeys(b))
        elif step == 12:
            b = a.symmetric_difference(some(9))
        elif step == 13:
            a.symmetric_difference_update(some(20))
        elif step == 14:
            a = a.intersection(some(60), range(40)) | set(some(9))
        else:
            b = set(a.copy()) if choose.random() < 0.5 else set(frozenset(some(12)))
        print(step, list(a), list(b))


for seed in range(40):
    check(seed)

print({10, 13, 36, 4, 7, 17}, [item for item in {10, 13, 36, 4, 7, 17}])
for item in {10, 13, 36, 4, 7, 17}:
    print(item, end=" ")
print(set({5: 1, 64: 2, 8: 3, 16: 4, 128: 5}), frozenset({1, 9, 17}).copy())
try:
    set().pop()
except KeyError as error:
    print(error)
words = {f"word{i}" for i in range(100)}
listed, popped = list(words), []
while words:
    popped.append(words.pop())
print(popped == listed, len(popped))


class Shown:
    def __repr__(self):
        return "shown"


print([Shown(), set(), frozenset(), {1}])

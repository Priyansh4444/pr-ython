"""`d[k] op= value` on a defaultdict puts the default in before it evaluates the value."""
from collections import Counter, defaultdict


def failing_lookup():
    totals = defaultdict(int)
    totals["a"] = 1
    seen = {}
    bad = 0
    for i in range(1500):
        try:
            for _ in totals.values():
                seen[i * 0.5] = 1
                totals[i * 3] += seen[i]
        except (KeyError, RuntimeError):
            bad += 1
    print(len(totals), bad, totals[3], totals[6])


def same_dict():
    parts = defaultdict(float)
    which = 1
    for i in range(1500):
        parts[i == 3] -= parts[which % 11]
    print(parts)


def failing_arithmetic():
    totals = defaultdict(int)
    bad = 0
    for i in range(1500):
        totals[-1] += 1
        try:
            for j in range(1):
                totals[-2] += 1
                totals[i] += 5 // (i % 3 + j)
        except ZeroDivisionError:
            bad += 1
    print(len(totals), bad, totals[0], totals[1], totals[-1], totals[-2])


def failing_index():
    totals = defaultdict(int)
    items = [1, 2, 3]
    bad = 0
    for i in range(1500):
        try:
            for j in range(2):
                totals[0.5] += 1
                totals[str(i + j)] += items[i]
        except IndexError:
            bad += 1
    print(len(totals), bad)


def sees_length():
    totals, counts = defaultdict(int), Counter()
    for i in range(1500):
        totals[i] += len(totals)
        counts[i] += len(counts)
    print(totals[5], sum(totals.values()), counts[5], sum(counts.values()))


def mixed_numbers():
    """An integer default among floats."""
    for step in (1, 0.5, -0.0):
        totals = defaultdict(int)
        totals[-1] = 0.5
        for i in range(1500):
            totals[i % 700] += step
        print(totals[7], totals[699], totals[-1], sum(totals.values()))


def steady():
    totals = defaultdict(int)
    for i in range(1500):
        totals[i % 13] += i // 2
        totals[i % 7] -= i % 5 * 3
    print(dict(totals))


for check in (failing_lookup, same_dict, failing_arithmetic, failing_index, sees_length, mixed_numbers, steady):
    check()
    check()

"""Counts past 2**53, where every second integer has no float: 2**53 + 1 is not 2.0**53. To be exact about or refused."""


def near(start, f):
    same = below = above = 0
    for i in range(-3000, 300):
        n = start + i
        if n == f: same += 1
        if n < f: below += 1
        if f <= n: above += 1
    return same, below, above


print(near(2 ** 53, 2.0 ** 53))

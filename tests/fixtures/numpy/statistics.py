"""Sums in the order in which they are rounded, extremes, medians and what is sorted or counted."""

import numpy as np

long = np.array([((at * 7919) % 10007 - 5000) / 37 for at in range(30000)])
for kind in (np.float32, np.float64):
    numbers = long.astype(kind)
    table = numbers.reshape(100, 300)
    for array in (numbers, numbers[::-1], numbers[1::3], table, table.T, table[:, 5:200], table[::2, ::-1]):
        for axis in (None, 0, -1):
            print(kind.__name__, axis, [getattr(np, name)(array, axis=axis).ravel()[:4].tolist() for name in ("sum", "mean", "std", "var", "min", "max")])
    print(np.ptp(numbers), np.median(numbers), np.median(table, axis=1)[:5], np.percentile(table, [5, 50, 99.5], axis=0)[:, :3])
    print(np.cumsum(numbers)[-3:], np.diff(numbers)[:4], numbers.argmax(), numbers.argmin(), table.argmax(axis=1)[:7])

whole = np.array([(at * 7919) % 23 - 11 for at in range(200)])
print(np.unique(whole), *np.unique(whole % 4, return_index=True, return_inverse=True, return_counts=True))
print(np.sort(whole)[:20], np.argsort(whole[:11], kind="stable"), np.bincount(whole + 11), np.count_nonzero(whole > 3), np.count_nonzero(whole.reshape(20, 10), axis=1))
print(np.searchsorted(np.sort(whole), [0, 5]), np.interp([0.5, 1.5, 9], [0, 1, 2], [0, 10, 40]), whole.reshape(20, 10).any(axis=1), (whole < 20).all())
print(np.unique(np.array([[1, 2], [0, 5], [1, 2]]), axis=0, return_counts=True))
print(np.allclose(long, long + 1e-9), np.array_equal(whole, whole[:-1]), np.isclose([1, 2], [1 + 1e-9, 2.1]))
print(np.isin(whole[:9], [3, -4]), np.isin(whole[:6].reshape(2, 3), 2.0, invert=True), np.isin([0.0, np.nan, 1.5], [-0.0, np.nan]), np.isin(3, [3]))
empty = np.zeros((0, 2))
print(empty.sum(), empty.sum(axis=0), empty.min(axis=1))
for work in (lambda: empty.min(axis=0), lambda: empty.max(), lambda: np.zeros((0, 0)).argmax()):
    try:
        work()
    except ValueError as problem:
        print(problem)

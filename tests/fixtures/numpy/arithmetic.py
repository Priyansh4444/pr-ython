"""Operators and functions on every pair of types, with the warnings that they cause."""

import warnings

import numpy as np

TYPES = [np.bool_, np.int8, np.uint8, np.int16, np.uint16, np.int32, np.uint32, np.int64, np.uint64, np.float32, np.float64]


def sample(kind, count=12):
    numbers = [(at * 7919) % 101 - (0 if kind in (np.uint8, np.uint16, np.uint32, np.uint64) else 50) for at in range(count)]
    return np.array(numbers, dtype=np.float64).astype(kind) if kind is np.bool_ else np.array(numbers, dtype=kind)


def attempt(name, work):
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        try:
            result = work()
            shown = (result.dtype, result.tolist()) if hasattr(result, "dtype") else (type(result), result)
        except (TypeError, ValueError, OverflowError) as problem:
            shown = (type(problem).__name__, str(problem))
    print(name, shown, [str(warning.message) for warning in caught])


for first in TYPES:
    for second in TYPES:
        a, b = sample(first), sample(second)[::-1]
        attempt(f"{first.__name__} {second.__name__} +", lambda: a + b)
        attempt(f"{first.__name__} {second.__name__} *", lambda: a * b)
        attempt(f"{first.__name__} {second.__name__} /", lambda: a[:4] / (b[:4] + b[:4]))
        attempt(f"{first.__name__} {second.__name__} <", lambda: a < b)
        attempt(f"{first.__name__} {second.__name__} max", lambda: np.maximum(a, b))

for kind in (np.int64, np.float32, np.float64):
    a, b = sample(kind), np.array([3, -3, 7, -7, 1, 2, 5, -5, 4, 9, -9, 6], dtype=kind)
    for name, work in [
        ("//", lambda: a // b), ("%", lambda: a % b), ("-", lambda: a - b), ("**2", lambda: a**2),
        ("neg", lambda: -a), ("abs", lambda: abs(a)), ("sign", lambda: np.sign(a)), ("mod", lambda: np.mod(a, 5)),
        ("scalar", lambda: 2 * a[3] + 1), ("clip", lambda: np.clip(a, -20, 20)),
    ]:
        attempt(f"{kind.__name__} {name}", work)

rows = np.arange(12).reshape(3, 4)
attempt("row", lambda: rows + np.arange(4))
attempt("column", lambda: rows * np.arange(3)[:, None])
attempt("shapes", lambda: rows + np.arange(3))
attempt("python int", lambda: np.uint8(200) + 100)
attempt("out of bounds", lambda: np.arange(3, dtype=np.uint8) + 300)
attempt("division by zero", lambda: np.array([1.0, 0.0, -1.0]) / 0)
attempt("overflow", lambda: np.array([1e300, 1.0]) * 1e300)
attempt("root", lambda: np.sqrt(np.array([4.0, -1.0])))
attempt("cast", lambda: np.array([1.5, np.nan]).astype(np.int32))

row = np.array([1, 2, 3])
row += np.array([1, 0, 2])
row *= 3
print(row)
try:
    row += np.arange(6).reshape(2, 3)
except ValueError as problem:
    print(problem)

far = np.array([((at * 7919) % 1000 - 500) / 37 for at in range(60)])
near = np.array([((at * 104729) % 1000 - 500) / 13 for at in range(60)])
for kind in (np.float32, np.float64):
    print(np.hypot(far.astype(kind), near.astype(kind)).tolist(), np.arctan2(far.astype(kind), near.astype(kind)).tolist())
print(np.hypot(3, 4), np.arctan2(-1, 0), np.arctan2(0.0, -0.0), np.hypot(np.inf, np.nan), np.hypot(np.arange(5), 2))
for name in ("sqrt", "log", "log2", "log10", "log1p", "exp", "expm1", "floor", "ceil", "rint", "trunc", "isfinite"):
    print(name, getattr(np, name)(abs(far) + 0.1).tolist())

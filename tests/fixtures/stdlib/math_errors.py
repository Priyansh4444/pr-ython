# math.hypot and math.dist to the last bit, and arguments outside of a function's domain.
import math
import random


def attempt(function, *args):
    try:
        return function(*args)
    except (OverflowError, ValueError, TypeError) as e:
        return f"{type(e).__name__}: {e}"


rng = random.Random(3)
for _ in range(3000):
    size = 2.0 ** rng.randint(-1070, 1010)
    count = rng.choice([1, 2, 2, 2, 3, 3, 5])
    p = [rng.uniform(-1, 1) * rng.choice([1, size, size]) for _ in range(count)]
    q = [rng.uniform(-1, 1) * rng.choice([1, size, size]) for _ in range(count)]
    print(math.hypot(*p), math.dist(p, q), math.dist(tuple(p), q))

inf, nan = math.inf, math.nan
print(math.hypot(), math.hypot(-3), math.hypot(nan, 1), math.hypot(nan, -inf), math.hypot(3, 4), math.hypot(2**70, 1))
print(math.dist((), ()), math.dist((1,), (True,)), math.dist([0, inf], [0, inf]))
print(attempt(math.dist, (1, 2), (1,)), attempt(math.dist, (1,)), attempt(math.hypot, "a"), attempt(math.hypot, 2**2000))
for function in [math.sin, math.cos, math.tan, math.asin, math.acos, math.sqrt, math.exp, math.atan]:
    print([attempt(function, x) for x in (inf, -inf, 2**2000)])
print(math.sqrt(2**70), math.floor(2**70), math.ceil(-(2**70)), math.atan2(2**70, 1), math.isclose(2**70, 2**70 + 1))

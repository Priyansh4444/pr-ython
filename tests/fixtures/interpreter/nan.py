import json
import math

x = float("nan")
y = float("nan")
print(x == x, x is x, x is y, x is float(x), x is +x, x is x.real)
print(x is -x, x is abs(x), x is round(x, 3), x is sum([x]))
print(math.copysign(1.0, float("-nan")), math.copysign(1.0, -x))
print(math.nan is math.nan, math.nan is x, math.nan is json.loads("NaN"))
print(json.loads("NaN") is json.loads("NaN"))
print(len({x, y, x, +x, x * 1.0, x + 0.0, x * 1.0}))
print({(x,): 7}.get((x,)), {(x,): 7}.get((y,)))
for items in ([x, 1.0, 2.0], [1.0, x, 2.0], [2.0, 1.0, x], [x, y]):
    print(min(items), max(items), min(items) is x, max(items) is x)
print(min([4, 2, 3], key=lambda _: x))


def fresh(n):
    return n * 1.0


def select(n):
    return min(n, 1.0)


# Compiled arithmetic must return a new NaN each time. min keeps its argument.
results = [x] * 500
selected = [x] * 500
for i in range(500):
    results[i] = fresh(x)
    selected[i] = select(x)
print(len(set(results)), len(set(selected)), x in results, x in selected)

inf = float("inf")
for i in range(500):
    results[i] = inf - inf
    selected[i] = -x
print(len(set(results)), len(set(selected)))

from functools import cache, lru_cache


@lru_cache(None)
def shown(x):
    return repr(x)


print(shown(1), shown(1.0), shown(True), shown("a"), shown(None), shown((1, 2)))


@cache
def many(*a):
    return repr(a)


print(many(1), many(1.0), many(1, 2), many(1.0, 2), many((1,)), many((1.0,)))
print(many(2.5), many(2), many(2.0), many(2**70), many(2.0**70), many(""), many())


@lru_cache(maxsize=2)
def pair(x, y):
    return [x, y]


print(pair(1, 2) is pair(1, 2), pair(1, True), pair(1, 1))

# Eviction follows use, not insertion.
calls = []


@lru_cache(maxsize=3)
def traced(n):
    calls.append(n)
    return n * n


for n in [1, 2, 3, 1, 4, 1, 2, 3, 4, 4, 1, 2, 3, 1]:
    traced(n)
print(calls)

state = 7
for _ in range(3000):
    state = (state * 1103515245 + 12345) % 2**31
    traced(state % 5)
print(len(calls), calls[-20:])


@lru_cache(maxsize=None)
def ways(i, left):
    if left == 0:
        return 1
    if i == 0 or left < 0:
        return 0
    return ways(i - 1, left) + ways(i, left - i)


print(ways(60, 60))


# A call that raises is not remembered.
@lru_cache(maxsize=4)
def fails(n):
    calls.append(("fails", n))
    if n < 0:
        raise ValueError(n)
    return n


for n in (-1, -1, 1, 1):
    try:
        fails(n)
    except ValueError as error:
        print("raised", error)
print(calls[-3:])

try:
    shown([])
except TypeError as error:
    print(type(error).__name__)

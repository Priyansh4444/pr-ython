"""Loops over sets and backwards ones, which take items as they go, and slices with a step."""

from collections import Counter, OrderedDict, deque


def attempt(function, *args):
    try:
        return function(*args)
    except Exception as error:
        return f"{type(error).__name__}: {error}"


def resume(iterator, change):
    """What an iterator gives before and after its source changes, and once more."""
    first = next(iterator, "end")
    change()
    return first, attempt(next, iterator), attempt(lambda: next(iterator, "end"))


numbers = {5, 3, 1, 40, 22}
print(list(numbers), next(iter(numbers)), [n for n in numbers if n > 4], sum(numbers))
print(resume(iter(numbers), lambda: numbers.add(9)))
print(resume(iter(numbers), lambda: numbers.discard(9)))
swapped = {1, 2, 3}
walk = iter(swapped)
print(next(walk), swapped.remove(3), swapped.add(4), list(walk), next(walk, "end"))
ended = iter({1})
print(list(ended), next(ended, "end"))


def grow(members):
    for member in members:
        members.add(member + 100)


print(attempt(grow, {1, 2, 3}), attempt(grow, {1}))
frozen = frozenset(range(6))
print(list(iter(frozen)), list(zip(frozen, numbers)), sorted(enumerate(frozen))[:2], max(frozen))
for left in {1, 2}:
    for right in {1, 2}:
        print(left, right, end="; ")
print()

for source in ((1, 2, 3), "añb", b"ab", range(5), range(1, 10, 4), range(9, 0, -3), range(0), {"a": 1, "b": 2}):
    backwards = reversed(source)
    print(next(backwards, "end"), list(backwards), next(backwards, "end"))
print("".join(reversed("héllo")), tuple(reversed(())), list(reversed("")), list(zip(reversed("ab"), reversed((1, 2)))))
print(list(reversed(range(-(2**62), 2**62, 2**61))))
first = 0
for first in reversed(range(10**15)):
    break
print(first)

table = {"a": 1, "b": 2, "c": 3, "d": 4}
del table["b"]
print(list(reversed(table)), list(reversed(table.values())), list(reversed(table.items())), list(reversed(table.keys())))
print([key + str(value) for key, value in reversed(table.items())])
print(resume(reversed(table), lambda: table.pop("a")))
print(resume(iter(table), lambda: table.pop("c")))
ordered = OrderedDict(a=1, b=2, c=3)
print(list(reversed(ordered)), list(reversed(ordered.items())))
print(resume(reversed(ordered), lambda: ordered.pop("a")))
print(resume(iter(ordered), lambda: ordered.pop("b")))
print(attempt(reversed, {1}), attempt(reversed, 5), attempt(reversed, iter([1])))

counts = Counter("abracadabra")
print(list(counts.elements()), next(counts.elements()), counts.most_common(2), counts.most_common(0))
counts.update({"z": -2, "y": 0, "b": 3})
print(list(counts.elements()), counts.most_common(), counts.most_common(99) == counts.most_common(None))
print(Counter({n: n % 5 for n in range(30)}).most_common(8), Counter({n: 1.5 * (n % 3) for n in range(9)}).most_common(4))
print(deque(reversed("abc")), sorted(reversed((3, 1, 2))))


def assigned(items, where, values):
    start, stop, step = where
    items[start:stop:step] = values
    return items


def cut(items, where):
    start, stop, step = where
    del items[start:stop:step]
    return items


for where in (
    (None, None, 2),
    (None, None, -2),
    (8, 1, -3),
    (1, 100, 4),
    (5, 1, 2),
    (-3, None, 1),
    (None, None, 0),
    (-1, -100, -1),
):
    size = len(list(range(9))[where[0] : where[1] : where[2]]) if where[2] != 0 else 0
    for values in ([0] * size, "x" * size, range(size), iter([7] * size), [1], [], 5):
        print(attempt(assigned, list(range(9)), where, values), end=" ")
    for values in (b"\0" * size, bytearray(b"z" * size), [65] * size, b"q", b"", 5, "x", [300]):
        print(attempt(assigned, bytearray(range(9)), where, values), end=" ")
    print(attempt(cut, list(range(9)), where), attempt(cut, bytearray(range(9)), where))
own = [1, 2, 3, 4]
own[::-1] = own
print(own)
own[::2] = own[1::2]
print(own)


def sieve(limit):
    prime = bytearray([1]) * (limit + 1)
    prime[0:2] = b"\0\0"
    for n in range(2, int(limit**0.5) + 1):
        if prime[n]:
            prime[n * n :: n] = bytes(len(range(n * n, limit + 1, n)))
    return sum(prime)


def sieve_of_flags(limit):
    prime = [True] * (limit + 1)
    prime[0] = prime[1] = False
    for n in range(2, int(limit**0.5) + 1):
        if prime[n]:
            prime[n * n : limit + 1 : n] = [False] * ((limit - n * n) // n + 1)
    return [n for n, flag in enumerate(prime) if flag][-3:]


print(sieve(10_000), sieve_of_flags(10_000))

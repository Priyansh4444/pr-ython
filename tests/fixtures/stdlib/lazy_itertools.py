# Every iterator of itertools takes from its sources only when it is asked for an item.
import itertools
from itertools import (
    accumulate, batched, chain, combinations, combinations_with_replacement, compress, count, cycle, dropwhile,
    filterfalse, groupby, islice, pairwise, permutations, product, repeat, starmap, takewhile, zip_longest,
)


def noisy(items, name="source"):
    for item in items:
        print(name, "gives", item)
        yield item


def attempt(function):
    try:
        print(function())
    except (TypeError, ValueError, ZeroDivisionError) as error:
        print(type(error).__name__, error)


# Endless sources.
print(list(takewhile(lambda x: x < 5, count())))
print(next(dropwhile(lambda x: x < 1000, count())), next(filterfalse(lambda x: x % 7, count(1))))
print(list(islice(pairwise(count()), 3)), list(islice(accumulate(count(1)), 6)))
print(list(islice(cycle("abc"), 8)), list(islice(cycle([]), 3)), list(islice(repeat("x"), 3)))
print(list(islice(batched(count(), 3), 2)), list(islice(starmap(pow, zip(count(), repeat(2))), 5)))
print(list(islice(compress(count(), cycle([1, 0, 0])), 4)), list(islice(chain([9], count()), 3)))
print(list(islice(chain.from_iterable(range(n) for n in count()), 8)))
print([(key, list(group)) for key, group in islice(groupby(count(), key=lambda x: x // 3), 3)])
for pick in permutations(range(40)):
    if pick[-2] == 37:
        print(pick[-4:])
        break
print(next(product(range(1000), repeat=5)), next(combinations(range(500), 250))[-1])

# Side effects come in the order of a lazy program.
for total in accumulate(noisy([1, 2, 3]), lambda a, b: print("add", a, b) or a + b, initial=10):
    print("total", total)
for a, b in zip_longest(noisy([1], "first"), noisy([2, 3], "second"), fillvalue="-"):
    print(a, b)
for item in chain(noisy("ab", "one"), noisy("c", "two")):
    print("got", item)
print([item for item in starmap(lambda a, b: print("call", a, b) or a * b, noisy([(1, 2), (3, 4)]))])

# What is left of a source afterwards, and asking again after the end.
numbers = iter(range(10))
print(list(takewhile(lambda x: x < 3, numbers)), list(numbers))
numbers = iter([1, 2, 5, 1, 7])
small = takewhile(lambda x: x < 3, numbers)
print(list(small), list(small), list(numbers))
numbers = iter(range(7))
print(next(batched(numbers, 3)), next(pairwise(numbers)), list(numbers))
for tool in (cycle([1]), pairwise([1]), compress([1], [0]), repeat(1, 1), product([1], [2]), combinations("ab", 2)):
    print(next(tool, "none"), next(tool, "end"))
three = product("ab")
print(list(three), list(three), next(three, "end"))

# Groups share their source.
groups = groupby("aabbbc")
first, letters = next(groups)
print(first, next(letters))
second, others = next(groups)
print(second, list(letters), list(others), list(others))
print([key for key, _ in groups], next(groups, "end"))
held = [group for _, group in groupby("aab")]
print([list(group) for group in held])
print([(key, len(list(group))) for key, group in groupby([1, 1.0, True, 2, None, None, "x"])])

# Selections of all sizes, in order.
for size in range(5):
    print(size, *(len(list(tool(range(4), size))) for tool in (permutations, combinations, combinations_with_replacement)))
    print(list(permutations("abc", size)), list(combinations("abcd", size)))
    print(list(combinations_with_replacement("abc", size)), list(product("ab", repeat=size)))
print(list(permutations("abcd")), list(permutations([])), list(combinations([], 1)))
print(list(product("ab", [], "c")), list(product()), list(product("ab", (1, 2), [None])))
print(sum(a * b for a, b in product(range(30), range(30))), sum(1 for _ in permutations(range(7), 5)))

# Errors, some of which leave an iterator that goes on.
attempt(lambda: list(batched([1, 2, 3], 2, strict=True)))
attempt(lambda: list(batched([1, 2, 3, 4], 2, strict=True)))
attempt(lambda: batched([1], 0))
attempt(lambda: chain([1], 2) and list(chain([1], 2)))
attempt(lambda: list(chain.from_iterable([[1], 2])))
attempt(lambda: pairwise(3))
attempt(lambda: list(accumulate([1, "a"])))
divide = accumulate([1, 0, 2], lambda a, b: a // b)
attempt(lambda: next(divide))
attempt(lambda: next(divide))
attempt(lambda: next(divide))
keep = takewhile(lambda x: 1 / x > 0, iter([1, 0, 2]))
attempt(lambda: next(keep))
attempt(lambda: next(keep))
attempt(lambda: next(keep))
print(itertools.count is count, chain([1], [2]) is not None)
flatten = chain.from_iterable
print(list(flatten(["ab", [1]])), list(map(list, map(chain.from_iterable, [["ab"], [[2], (3,)]]))))

from itertools import chain, count, islice, cycle, product, permutations, combinations, repeat
print(list(chain([1], "ab", (2,))), list(islice(count(5, 2), 4)), list(islice(range(10), 2, 8, 3)))
print(list(product([1, 2], "ab")), list(permutations([1, 2, 3])), list(combinations("abcd", 2)), list(permutations("abc", 2)), list(repeat(7, 3)))
print(list(combinations([1, 2], 3)), list(product()), len(list(product(range(3), range(4), range(2)))))
print(sum(1 for p in permutations(range(6)) if p[0] < p[-1]), sum(1 for c in combinations(range(12), 4)))
from functools import reduce
print(reduce(lambda a, b: a * b, [1, 2, 3, 4]), reduce(lambda a, b: a + b, [], "e"))

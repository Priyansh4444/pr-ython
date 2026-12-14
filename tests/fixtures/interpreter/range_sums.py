# Compare ascending, descending, empty, singleton and uneven ranges.
for lo in (-40, -7, -1, 0, 1, 6, 31, 62):
    for hi in (-37, -7, -1, 0, 1, 7, 16, 33):
        for step in (-10, -3, -1, 1, 2, 5, 13):
            values = range(lo, hi, step)
            print(
                sum(i for i in values),
                sum(17 for i in values),
                sum((i * i for i in values), start=-23),
                sum((3 - i * 7 for i in values), 100),
                sum((i + 1) * (i - 2) for i in values),
                sum(2 * i * i + 3 * i - 4 for i in values),
                sum(i ** 2 for i in values),
            )

for values in (
    range(4000000000, 4000000007),
    range(-9223372036854775807, 9223372036854775807, 9223372036854775807),
    range(9223372036854775807, 9223372036854775802, -1),
    range(-9223372036854775807, -9223372036854775801),
):
    print(sum(i * i for i in values), sum((i - 1 for i in values), 9223372036854775807))

# Neither the expression's spelling nor the function name proves integer semantics.
def check(range):
    return sum(i * i for i in range(6))


print(check(lambda n: [0.5, 2.25, 3]))
print(sum((i + 1 for i in range(7)), 0.25))
print(sum(i * i for i in range(31) if i % 2))
print(sum(i * i * i for i in range(-5, 9)))
print(sum(i + j for i in range(4) for j in range(i)))
i = 100
g = (i * i for i in range(-7, 11, 2))
print(next(g), sum(g), next(g, None), i)
it = iter(range(8))
print(next(it), sum(i + 1 for i in it), next(it, None))
seen = []


def observe(i):
    seen.append(i)
    return i


print(sum((i + 1) * observe(i) for i in range(5)), seen)
try:
    print(sum(i * (1 // (i - 3)) for i in range(8)))
except ZeroDivisionError:
    print("raised")

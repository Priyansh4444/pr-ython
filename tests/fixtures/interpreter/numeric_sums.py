nan = float("nan")
for values in (
    [],
    [True, -2, False, 7],
    [1e16, 1.0, -1e16],
    [1e16, 1, -1e16],
    [1e16, 1, 0, -1e16],
    [1e16, 1.0, 2**100, -(2**100), -1e16],
    [2**63 - 1, 1, -(2**63), 1e16, 1.0, -1e16],
    [1e308, 1e308],
    [-0.0, -0.0],
    [nan, 1.0],
    [float("inf"), float("-inf")],
):
    for start in (0, 0.0, -0.0, True, False, 2**80):
        print(sum(values, start), sum(tuple(values), start=start), sum((x for x in values), start))

print(sum([True, 2, 0.1, 0.7]), sum([True, 1, False, 0.1, 0.2, 3]), sum([0.5, True, 2, 0.25]))
print(sum([1, -8, 1.25, 0.1, 1e16, 1.0, -1e16] * 2500, 199))
print(sum([nan]) is nan, sum([], nan) is nan)


# An unsupported operand can mutate a list in __radd__. The reduction must
# observe the new item once and release any borrowed slice before calling it.
class Append:
    def __radd__(self, left):
        items.append(17)
        print("adding", left)
        return left + 3


items = [2, 1.5, Append(), 1]
print(sum(items), len(items))
try:
    print(sum([1], 2, start=3))
except TypeError as error:
    print(str(error))
try:
    print(sum([b"item"], b""))
except TypeError as error:
    print(str(error))

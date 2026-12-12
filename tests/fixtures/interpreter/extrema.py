nan = float("nan")
for pick in (min, max):
    for values in (
        [7, 2, -8, -8, 7],
        [0.0, -0.0],
        [-0.0, 0.0],
        [nan, 2.0, -3.0],
        [2.0, nan, -3.0],
        ["ω", "aa", "🙂", "a"],
        [True, 1, 1.0],
        [2**53 + 1, float(2**53)],
        [2**64 + 1, float(2**64)],
    ):
        print(pick(values), pick(tuple(values), key=None), pick(x for x in values))
    print(pick([nan, float("nan")]) is nan)
    print(pick([], default=42), pick((), key=None, default=False))
    try:
        pick([])
    except ValueError as error:
        print(str(error))
    try:
        pick([7, 2, "x"])
    except TypeError as error:
        print(str(error))


def record(item):
    visited.append(item)
    if item == 3:
        data.append(-1)
    return item


for pick in (min, max):
    visited = []
    data = [3, 2]
    print(pick(data, key=record), visited, data)

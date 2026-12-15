# Compare 3,000 sums and 6,000 extrema across lists, tuples and generators.
# Include a phase of cancellation so compensation and plain addition differ.
values = (
    0,
    True,
    False,
    -1,
    2**63 - 1,
    -(2**63),
    2**64,
    2**130,
    2**1024,
    2**54 + 1,
    1e16,
    -1e16,
    -0.0,
    1e-300,
    0.1,
    float("inf"),
    float("-inf"),
    float("nan"),
    1.0,
    2**53 + 1,
)
starts = (0, -0.0, False, True, 2**63 - 1, 2**100, 1e16, -1e16, 0.25, float("nan"))


def record(seq, start):
    try:
        answer = sum(seq, start)
        print(type(answer).__name__, repr(answer))
    except OverflowError as error:
        print(str(error))


for x in values:
    for start in starts:
        for seq in (
            [],
            [x],
            [1e16, x, -1e16],
            [0.1, x, 1, True],
            [1, x, 0.0, float("nan")],
        ):
            # CPython 3.15.3 changed how it adds a bool to a float.
            items = [start, *seq]
            if not (any(type(v) is bool for v in items) and any(type(v) is float for v in items)):
                record(seq, start)
                record(tuple(seq), start)
                record((n for n in seq), start)
            for pick in (min, max):
                for result in (
                    pick(seq, default=start),
                    pick(tuple(seq), default=start),
                    pick((n for n in seq), default=start),
                ):
                    print(type(result).__name__, repr(result))

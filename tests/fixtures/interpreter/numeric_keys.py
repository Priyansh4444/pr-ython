# Equal numbers are one key, whatever their type, alone and inside tuples.
numbers = [0, -0.0, False, 1, 1.0, True, -1, -1.0, 7, 8, 8.0, 2**53, 2.0**53, 2**62, 2.0**62, -(2**63), -(2.0**63)]
numbers += [2**63 - 1, 2**63, 2.0**63, 2**64, 2.0**64, 10**30, 1e30, 0.5, 1.5, -2.25, float("inf"), float("-inf")]
table = {}
for i, n in enumerate(numbers):
    table.setdefault(n, []).append(i)
print(table)
print({(n, "x"): i for i, n in enumerate(numbers)})
print(len(set(numbers)), [n in table for n in (3, 8.5, 1e31, True, 2**62 + 1)])
for step in (1, 8, 1024, 2**20, 2**52, 2**56, -3):
    seen = {i * step: i for i in range(120)}
    floats = {float(i * step): i for i in range(120)}
    print(step, len(seen), seen == floats, sum(seen[i * step] for i in range(120)), 120 * step in seen)
    for i in range(0, 120, 2):
        del seen[i * step]
    print(list(seen.values())[:5], len(seen), 2 * step in seen, 3 * step in seen)
nan = float("nan")
print(nan in {nan: 1}, float("nan") in {nan: 1})

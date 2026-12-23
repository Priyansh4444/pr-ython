def mul(a, b): return [[sum(x * y for x, y in zip(r, c)) for c in zip(*b)] for r in a]
m = [[1, 2], [3, 4]]
r = [[1, 0], [0, 1]]
for _ in range(10): r = mul(r, m)
print(r, [list(row) for row in zip(*r)])
for row in r: print(" ".join(f"{v:>10}" for v in row))

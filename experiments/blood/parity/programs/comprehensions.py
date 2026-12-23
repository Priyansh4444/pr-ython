print([x * y for x in range(3) for y in range(3) if x != y], [[i * j for j in range(3)] for i in range(3)])
print({x: x ** 2 for x in range(4)}, {x % 3 for x in range(9)}, sum(x for x in range(10) if x % 2), list(x for x in "ab"))
print([(a, b) for a, b in zip([1, 2], "xy")], [x for x in [1, 2, 3] if x > 1 if x < 3], [x if x else "z" for x in (0, 1)])
x = "outer"
print([x for x in range(3)], x)
g = (i * i for i in range(5))
print(next(g), next(g), list(g), list(g), next(g, "end"))
print([len(w) for w in "the quick brown".split()], [f() for f in [lambda i=i: i for i in range(3)]])
def f(n): return [n + k for k in range(n)], {n: [n for n in range(2)]}
print(f(3))
print([y for x in [[1, 2], [3]] for y in x], any(c == "b" for c in "abc"), dict((k, 1) for k in "ab"))
print([[y for y in range(x)] for x in range(4)], max((abs(v), v) for v in (-3, 2)))

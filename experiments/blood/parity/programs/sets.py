a = {3, 1, 2}
b = {2, 3, 4}
print(a, a | b, a & b, a - b, a ^ b, len(a), 2 in a, a == {1, 2, 3}, a < {1, 2, 3, 4}, a <= a, a.isdisjoint({9}))
a.add(10); a.discard(99); a.remove(1); print(a)
a.update([5, 6, 100]); print(sorted(a), a)
print({i % 7 for i in range(50)}, set(), set([1, 1, 2]), frozenset([1, 2]), {33, 1, 65, 97, 129})
s = set()
for i in range(20): s.add(i * 37 % 101)
print(s, len(s))
for i in range(0, 101, 3): s.discard(i)
print(s)
print(a.union([1], [2]), {1, 2}.intersection([2, 3]), {1, 2}.difference([1]), {1, 2}.symmetric_difference({2, 3}), {1}.issubset([1, 2]))
print(len({"x", "y", "x"}), "x" in {"x"}, sorted({"b", "a"}), {1.5, 2}, {-1, -2, -3})
x = {5, 6}; x -= {5}; x |= {7}; print(x, x.pop() in (6, 7))

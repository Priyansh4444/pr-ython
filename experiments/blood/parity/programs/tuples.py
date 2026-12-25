t = (1, "a", 2.5, None, True)
print(t, len(t), t[1], t.index("a"), t.count(1), (1,), (), t + (3,), (1, 2) * 2)
print((1, 2) < (1, 3), (1, 2) == (1, 2), (1, 2) == [1, 2], hash((1, 2)) == hash((1, 2)))
a, b = 1, 2
a, b = b, a
print(a, b, tuple([1, 2]), tuple("ab"), max((3, 1), (2, 9)), sorted([(2, "b"), (1, "z"), (2, "a")]))
def f(): return 1, 2
x, y = f(); print(x + y)
print(hash((1, 2, 3)), hash(()), hash((1, (2, 3))), hash(1.5), hash(-1), hash(2**61 - 1), hash(True), hash(1e20))

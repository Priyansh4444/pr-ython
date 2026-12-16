# operands at hand: every path must fall back with operands untouched
class P:
    k = 7
    def __init__(self): self.n, self.l, self.s = 3, [1, 2, 3], "ab"
    @property
    def two(self): return 2
    @property
    def bad(self): return self.nope
    @two.setter
    def two(self, v): print("set", v)
class D:
    pass
p = P()
undefined_name = 1
del undefined_name
def show(run):
    try: print(run())
    except Exception as e: print(type(e).__name__, e)
def idx(l, i, v):
    l[i] = v
    return l
for i in (-4, -3, -1, 0, 2, 3, 2**70, -2**70, True, "a", None, 1.0):
    show(lambda: p.l[i])
    show(lambda: idx([1, 2, 3], i, "new"))
    show(lambda: (1, 2, 3)[i])
big = 2**62
show(lambda: p.l[big + big]); show(lambda: p.l[p.n - 1]); show(lambda: p.l[p.n * 1]); show(lambda: p.l[p.two - 1])
p.n += 1; p.n -= 3; p.n *= big * 2; print(p.n); p.two += 5; p.k += 1; print(p.k, P.k, p.s * 2, p.n + 1, p.n - p.n)
p.l += [4]; p.s += "c"; print(p.l, p.s, p.two, p.k)
def f():
    x = 1.5; y = 2
    def g(): return x * x, x - x, y * y, y + x, x < y, x == 1.5, y is None, y is not None, p is p, p is not P, p == p, p != 3
    print(g()); x = 3; print(g())
    def u(): return z
    show(u); show(lambda: z + 1); show(lambda: z < 1); show(lambda: p.l[z]); z = 0; print(u())
    del y; show(g)
f()
show(lambda: p.bad); show(lambda: p.gone); show(lambda: undefined_name < 3); show(lambda: p.l[undefined_name])
nan = float("nan"); print(nan == nan, nan != nan, nan < 1.0, nan is nan, p.s == p.s, "a" < "b", p.s >= "abc", p.s != "x")




print(P.k, p.k); P.k = [1]; print(p.k, P().k); P.kk = P.k; print(p.kk is P.k)
def tp():
    t = (1, 2); t[0] = 5
show(tp)
def ds():
    d = {1: 2}; d[1] = 3; d["x"] = d; d["x"][1] += 1; return d[1]
show(ds)
m = [[0] * 3 for _ in range(2)]; m[1][2] = 5; m[0][-1] = m[1][2] - 1; m[1][0] += 2; print(m)
l = [1]; l[0] = l; print(len(l[0][0])); l[0] = None; print(l)
P.n = property(lambda self: 99); print(p.n, p.n + 1, p.n < 3)

# Membership in sets and dictionaries, and dataclasses made from just their arguments.
from dataclasses import dataclass, field
table, names = {1: 2, "a": 3, 2.0: 4}, {"b", 5, True, (1, 2)}
print([x in table for x in (1, True, 2, "a", "b", None, 1.0, (1,))], [x not in names for x in (1, 5, 5.0, "b", (1, 2), "")])
for test in (lambda: 1 in 5, lambda: [] in names, lambda: "a" in "cab", lambda: p in table):
    try: print(test())
    except TypeError: print("TypeError")

@dataclass
class Point:
    x: int
    y: int = 2
    tags: list = field(default_factory=list)
    z: int = 5

@dataclass
class Small:
    x: int
    y: int = 2

print(Point(1), Point(1, 3), Point(1, 3, [4], 6), Point(y=1, x=2), Small(1), Small(1, 2) == Small(1), Small(y=0, x=1))
for call in (lambda: Small(), lambda: Small(1, 2, 3), lambda: Small(1, x=2), lambda: Small(1, w=2), lambda: Point(y=1)):
    try: print(call())
    except TypeError: print("TypeError")
one = Point(1); one.tags.append(one.x); print(one, Point(1).tags)

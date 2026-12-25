class P:
    """doc"""
    count = 0
    def __init__(self, x, y=0):
        self.x = x; self.y = y
        P.count += 1
    def __repr__(self): return f"P({self.x}, {self.y})"
    def __eq__(self, o): return isinstance(o, P) and (self.x, self.y) == (o.x, o.y)
    def __add__(self, o): return P(self.x + o.x, self.y + o.y)
    def __lt__(self, o): return self.x < o.x
    def __bool__(self): return self.x != 0
    def __len__(self): return 2
    def __getitem__(self, i): return (self.x, self.y)[i]
    def norm(self): return (self.x ** 2 + self.y ** 2) ** 0.5
    @property
    def total(self): return self.x + self.y
    @staticmethod
    def zero(): return P(0)
    @classmethod
    def make(cls, v): return cls(v, v)
a, b = P(1, 2), P(3, 4)
print(a, b, a + b, a == P(1, 2), a != b, a < b, bool(P(0)), len(a), a[1], b.norm(), a.total, P.zero(), P.make(5), P.count)
print([a, b], str(a), sorted([b, a]), max(a, b), a in [P(1, 2)], f"{a}", P.__name__, type(a).__name__, isinstance(a, P))
class Q(P):
    def __init__(self, x):
        super().__init__(x, 1)
        self.z = 9
    def norm(self): return super().norm() + 100
    def __str__(self): return "Q!"
q = Q(0)
print(q, repr(q), q.norm(), q.z, isinstance(q, P), issubclass(Q, P), Q.make, sep=" | ") if False else print(q, repr(q), q.norm(), q.z, isinstance(q, P), issubclass(Q, P))
a.x += 5; a.new = [1]; a.new.append(2); print(a, a.new, hasattr(a, "new"), getattr(a, "zz", None), hasattr(a, "zz"))
setattr(a, "k", 3); print(a.k, getattr(a, "k")); del a.k; print(hasattr(a, "k"))
try: a.nope
except AttributeError as e: print(e)
try: a.total = 3
except AttributeError as e: print(e)
try: P()
except TypeError as e: print(e)
m = a.norm; print(m())

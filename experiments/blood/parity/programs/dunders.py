class V:
    def __init__(self, v): self.v = v
    def __repr__(self): return f"V{self.v}"
    def __sub__(self, o): return V(self.v - (o.v if isinstance(o, V) else o))
    def __rsub__(self, o): return V(o - self.v)
    def __mul__(self, o): return V(self.v * o)
    __rmul__ = __mul__
    def __neg__(self): return V(-self.v)
    def __abs__(self): return V(abs(self.v))
    def __iadd__(self, o): self.v += o; return self
    def __call__(self, *a): return sum(a) + self.v
    def __contains__(self, x): return x == self.v
    def __iter__(self): return iter(range(self.v))
    def __setitem__(self, k, v): self.v = (k, v)
    def __delitem__(self, k): print("del", k)
    def __enter__(self): print("enter"); return self
    def __exit__(self, *a): print("exit", a[0]); return True
    def __int__(self): return 7
    def __float__(self): return 7.5
    def __le__(self, o): return self.v <= o.v
    def __truediv__(self, o): return NotImplemented
v = V(3)
print(v - 1, 10 - v, v * 2, 2 * v, -v, abs(V(-4)), v(1, 2), 3 in v, 4 in v, list(v), int(v), float(v), v <= V(4), v >= V(4))
v += 5; print(v)
with V(1) as w: print("in", w); raise ValueError("x")
print("after")
v[1] = 2; print(v); del v[9]
try: v / 2
except TypeError as e: print(e)
class It:
    def __init__(self, n): self.n = n
    def __iter__(self): return self
    def __next__(self):
        if self.n == 0: raise StopIteration
        self.n -= 1
        return self.n
print(list(It(3)), sum(It(4)), [x for x in It(2)], max(It(5)), dict(zip(It(2), "ab")))
class G:
    def __getattr__(self, n): return n + "!"
print(G().foo, G().bar)
class E:
    def __eq__(self, o): return True
print(E() == 5, 5 == E(), E() != 5)
class S:
    def __str__(self): return "str"
print(S(), f"{S()}", str(S()), "%s" % S(), "{}".format(S()))
class F:
    def __format__(self, s): return "<" + s + ">"
print(f"{F():abc}", format(F(), "x"))

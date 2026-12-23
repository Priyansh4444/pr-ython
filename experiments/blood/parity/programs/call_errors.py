def f(a, b, *, c): pass
def g(a, b=1): pass
def h(): pass
def k(a, b, c, d): pass
class C:
    def m(self, x): pass
class D: pass
tests = [lambda: f(), lambda: f(1), lambda: f(1, 2), lambda: f(1, 2, 3, c=1), lambda: g(), lambda: g(1, 2, 3), lambda: g(1, z=2), lambda: g(1, a=2), lambda: h(1), lambda: h(1, 2), lambda: k(1), lambda: k(), lambda: C().m(), lambda: C().m(1, 2), lambda: C(1), lambda: C().q, lambda: C.q, lambda: C.m(), lambda: D()(), lambda: D()[0], lambda: D() + 1, lambda: D() < D(), lambda: len(D()), lambda: iter(D()), lambda: f(1, 2, c=3, **{"c": 4}) if False else 0, lambda: [].append(), lambda: [].append(1, 2), lambda: {}.get(), lambda: h(*5), lambda: h(**5), lambda: D().x.y]
for t in tests:
    try: print("ok", t())
    except Exception as e: print(type(e).__name__, "|", e)

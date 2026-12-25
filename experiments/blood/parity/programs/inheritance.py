class A:
    def who(self): return "A"
    def hi(self): return "hi " + self.who()
class B(A):
    def who(self): return "B" + super().who()
class C(A):
    def who(self): return "C" + super().who()
class D(B, C):
    def who(self): return "D" + super().who()
print(D().hi(), B().hi())
class MyErr(ValueError):
    def __init__(self, code):
        super().__init__(f"code {code}")
        self.code = code
class Plain(Exception): pass
try: raise MyErr(5)
except ValueError as e: print(e, e.code, type(e).__name__, repr(e), e.args)
try: raise Plain("x", 1)
except Exception as e: print(e, repr(e))
try: raise Plain
except Plain as e: print(repr(e), [str(e)])
from abc import ABC, abstractmethod
class Shape(ABC):
    @abstractmethod
    def area(self): ...
    def show(self): return f"{type(self).__name__} {self.area()}"
class Sq(Shape):
    def __init__(self, s): self.s = s
    def area(self): return self.s ** 2
print(Sq(3).show())
try: Shape()
except TypeError as e: print(e)
class Slots:
    __slots__ = ("a", "b")
    def __init__(self): self.a = 1
s = Slots(); s.b = 2; print(s.a, s.b)
try: s.c = 1
except AttributeError as e: print(e)
class K:
    n = 0
    items = []
    def add(self, x): self.items.append(x); self.n += 1
k, j = K(), K(); k.add(1); j.add(2); print(k.items, k.n, K.n, K.items is j.items)

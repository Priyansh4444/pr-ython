# What class and mapping patterns refuse, builtin classes in them, and when `__eq__` runs.
import collections, pathlib, datetime
class A: pass
class B: __match_args__=["x"]
class C: __match_args__=("x",3)
class D:
    __match_args__=("x","y")
    x=1;y=2
def t(f):
    try: print(f())
    except Exception as e: print(type(e).__name__, e)
def a(v):
    f=3
    match v:
        case f(): return 1
def b(v):
    match v:
        case A(x): return 1
def c(v):
    match v:
        case B(x): return 1
def d(v):
    match v:
        case C(x,y): return 1
def e(v):
    match v:
        case D(x,y,z): return 1
def g(v):
    match v:
        case D(1,x=1): return 1
def h(v):
    match v:
        case int(1,2): return 1
def i(v):
    match v:
        case pathlib.Path(x): return 1
def j(v):
    match v:
        case datetime.datetime(x): return 1
def k(v):
    match v:
        case collections.Counter(x): return x
def l(v):
    match v:
        case object(x): return x
class K: a=1; b=1.0; u=[]
def m(v):
    match v:
        case {K.a:x, K.b:y}: return x
def n(v):
    match v:
        case {K.u:x}: return x
def o(v):
    match v:
        case collections.deque(x): return x
def p(v):
    match v:
        case ValueError(x): return x
def q(v):
    match v:
        case K.zzz: return x
for f,v in ((a,1),(b,A()),(c,B()),(d,C()),(e,D()),(g,D()),(h,1),(i,pathlib.Path()),(j,datetime.datetime(2000,1,1)),(k,collections.Counter("aab")),(l,1),(m,{1:2,3:4}),(n,{1:2}),(o,collections.deque()),(p,ValueError(1)),(q,1)):
    t(lambda: f(v))
import os
match os.environ:
    case {"HOME": x}: print("environ mapping", type(x))
match pathlib.Path("/a/b").parents:
    case [*x]: print("parents seq", x)
class R:
    def __eq__(self, other): print("eq"); return True
r = R()
print((r,) == (1, 2), (1, 2) != (r,), [r] == [1, 2], ([r],) == ([1, 2],), (1, r) == (2, 1, 1), [[r], 1] != [[1, 2], 1], (r, 2) == (1, 3, 4))
class Seen:
    def __init__(self, v): self.v = v
    def __getattr__(self, name):
        print("get", name)
        if name in "pq": return self.v
        raise AttributeError(name)
for v in (Seen(1), Seen([1, 2])):
    match v:
        case Seen(p=2) | Seen(z=1): print("no")
        case Seen(p=[_, n], q=[*m]) if print("guard") or n > 1: print(n, m)
        case Seen(p=int(n)): print("int", n)
total = 0
for v in ["add", 1, "sub", 2.0, None, True, b"x", "é"] * 400:
    match v:
        case "add" | "é": total += 1
        case 1: total += 10
        case 2: total += 100
        case None: total += 1000
        case _: total -= 1
print(total)

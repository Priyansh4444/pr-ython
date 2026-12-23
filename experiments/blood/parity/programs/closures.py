def counter(start):
    state = [start]
    def get(): return state[0]
    def bump(by=1):
        state[0] += by
        return get()
    return get, bump
g, b = counter(5)
b(); b(10); print(g())
def make(n):
    def a(x):
        def c(y): return x * y + n
        return c
    return a
print(make(1)(2)(3))
def fib():
    memo = {}
    def f(n):
        if n in memo: return memo[n]
        r = n if n < 2 else f(n - 1) + f(n - 2)
        memo[n] = r
        return r
    return f
print(fib()(80))
x = "global"
def t():
    x = "local"
    class C:
        y = x
        def m(self): return x
    return C.y, C().m()
print(t())
def deco(f):
    def w(*a, **k):
        print("call", f.__name__, a, k)
        return f(*a, **k)
    return w
@deco
@deco
def h(a, b=1): return a + b
print(h(1, b=5))

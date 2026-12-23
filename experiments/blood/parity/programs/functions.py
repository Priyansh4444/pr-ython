def f(a, b=2, *args, c=3, **kw): return (a, b, args, c, kw)
print(f(1), f(1, 5), f(1, 2, 3, 4), f(1, c=9), f(1, z=1, y=2), f(*[1, 2, 3], **{"c": 4, "q": 5}))
def g(x, /, y, *, z): return x + y + z
print(g(1, 2, z=3), g(1, y=2, z=3))
def fact(n): return 1 if n < 2 else n * fact(n - 1)
print(fact(10), fact(20))
def outer():
    n = 0
    def inc():
        nonlocal n
        n += 1
        return n
    return inc
i = outer(); i(); i(); print(i())
def d(x, acc=[]): acc.append(x); return acc
d(1); print(d(2))
fs = [lambda x, k=k: x + k for k in range(3)]
print([h(10) for h in fs])
fs = [lambda: k for k in range(3)]
print([h() for h in fs])
total = 0
def add(n):
    global total
    total += n
add(5); add(6); print(total)
def none(): pass
print(none(), f.__name__, (lambda: 0).__name__, outer.__name__)
def compose(*fs):
    def run(x):
        for f in fs: x = f(x)
        return x
    return run
print(compose(lambda x: x + 1, lambda x: x * 2, str)(3) + "!")
def ann(x: int, y: "str" = "a") -> list: return [x, y]
print(ann(1))

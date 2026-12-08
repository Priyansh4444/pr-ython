# Hot calls that leave parameters to their defaults: literal ints, negative numbers, floats and
# bools, through compiled callers, recursion, redefinition and non-numeric defaults.
def scale(x, k=2, off=-1, f=0.5, flag=True):
    return (x * k + off) * f if flag else x - off


def rec(n, acc=0):
    if n == 0:
        return acc
    return rec(n - 1, acc + n)


def card(c, new=False):
    return c if new else min(c, 10)


t = 0.0
u = 0
for i in range(5000):
    t += scale(i) + scale(i, 3) + scale(i, 3, 4) + scale(i, 1, 1, 2.0) + scale(i, 1, 1, 1.0, False)
    u += rec(i % 50) + card(i % 13) + card(i % 13, True)
print(t, u)


def scale(x, k=10):
    return x * k


v = 0
for i in range(3000):
    v += scale(i)
print(v)

limit = 7


def clip(x, top=limit):
    return min(x, top)


w = 0
for i in range(3000):
    w += clip(i % 11)
print(w)


def label(x, unit="ms"):
    return x


z = 0
for i in range(3000):
    z += label(i)
print(z)

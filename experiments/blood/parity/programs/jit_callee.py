"""The function behind a name or a variable changes while the loop that calls it runs as machine code."""


def one(x): return x + 1
def two(x): return x * 2
def text(x): return str(x)
def three(x, y=5): return x - y


step = one


def by_name(n):
    global step
    out = 0
    for i in range(n):
        if i == n - 700: step = two
        if i == n - 300: step = three
        out = (out + step(i)) % 1009
    step = one
    return out


def swap(fs, n):
    f = fs[0]
    out = 0
    for i in range(n):
        f = fs[i * len(fs) // n]
        out = (out + f(i)) % 1009
    return out


def given(f, n):
    out = 0
    for i in range(n): out = (out + f(i)) % 997
    return out


def fall(n): return 0 if n == 0 else 1 + fall(n - 1)


def old(n):
    global fall
    before, seen = fall, []
    for i in range(600):
        if i == 400: fall = two
        seen.append(before(n))
    fall = before
    return seen[0], seen[399], seen[400], seen[-1]


print(by_name(3000), by_name(3000))
print(swap([one, two], 3000), swap([one, two, three, one], 4000))
print([given(f, 800) for f in (one, two, one, three, two, two, one)])
print(old(9))
last = ""
for i in range(900):
    g = one if i < 800 else text
    last = g(i)
print(last)

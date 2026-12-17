# Walrus targets in comprehensions bind in the function around them.
data = [3, 8, 1, 9, 4]
print([last := x for x in data], last)
if any((found := x) > 7 for x in data): print(found)
print(all((bad := x) < 9 for x in data), bad)
print({(k := x % 3): (v := x) for x in data}, k, v)
print([y for x in data if (y := x * 2) > 6], y)
print([[(inner := a * b) for a in (1, 2)] for b in (3, 4)], inner)
print(sorted({(s := str(x)) for x in data}), s)

def local(items):
    total = 0
    sums = [total := total + x for x in items]
    lines = [m for x in items if (m := x % 4)]
    return sums, total, lines, m

def shared(items):
    count = 0
    def step():
        nonlocal count
        return [count := count + 1 for _ in items]
    first = step()
    return first, step(), count

def outer(items):
    global seen
    return [seen := x for x in items], (lambda: [w := x + 1 for x in items] + [w])()

def lazy():
    g = (z := x for x in data)
    z = None
    before = z
    next(g); one = z
    next(g)
    return before, one, z, list(g), z

def hot(n):
    hits = 0
    for i in range(n):
        if any((m := x) > i % 11 for x in data): hits += m
        t = [q := i + x for x in data]
        hits += q - t[0]
    return hits, m, q

def scan(items):
    prev = None
    return [(prev, prev := x) for x in items], prev

def unset():
    [u := x for x in ()]
    return u

def nested(rows):
    return [cell for row in rows if (n := len(row)) for cell in row if (c := cell) != n], n, c

print(local(data), shared(data), outer(data), seen)
print(lazy(), hot(5000), scan(data), nested([[1, 2], [], [3]]))
try: unset()
except UnboundLocalError as e: print(e)
class C:
    make = lambda self: [p := x for x in data] and p
print(C().make(), [(lambda: (r := x) + r)() for x in data])
print([i for i in range(5) if (lambda i: (j := i) % 2)(i)])
# In targets, defaults, bases and the other parts of statements.
def parts(n):
    d = {}
    d[(y := 1)] = (z := 2)
    assert (a := 3), "x"
    for d[(b := 4)] in [(c := 5)]: pass
    del d[(e := 1)]
    class C((g := object)): pass
    def h(q=(i := 6)): return q
    try: raise ValueError from (j := None)
    except (k := ValueError): pass
    with open(__file__) as d[(l := 7)]: d[l].close()
    del d[l]
    return d, y, z, a, b, c, e, g is object, h(), i, j, k
print(parts(1))




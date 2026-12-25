import pprint, random
d = {"b": [1, 2, 3], "a": {"x": "y" * 50, "z": ["long string number %d" % i for i in range(8)]}, "c": (1,), "e": {1, 2, 3}, "f": frozenset([1])}
pprint.pprint(d)
pprint.pp(d)
print(pprint.pformat([d, d], width=40, indent=2))
pprint.pprint("the quick brown fox jumps over the lazy dog " * 4)
pprint.pprint([1, 2, None, True, 1.5])
pprint.pprint({"a": 1}, compact=True)
pprint.pprint(list(range(60)), compact=True, width=50)
pprint.pprint({"a": {"b": {"c": {}}}}, depth=2)
pprint.pprint([["a" * 30, ["b" * 30, ["c" * 30]]]], depth=2)
from collections import namedtuple
P = namedtuple("P", "x y")
pprint.pprint([P(1, 2)])
pprint.pprint({"k%d" % i: i for i in range(20)}, sort_dicts=False)
print(pprint.saferepr(d))
pprint.pprint(b"abc" * 40); pprint.pprint([b"abcd" * 40, b"\n\x00" * 30])
rnd = random.Random(5)
def make(n):
    k = rnd.randrange(9 if n else 4)
    if k == 0: return rnd.randrange(-10**6, 10**6)
    if k == 1: return "".join(rnd.choice("ab \n'\"é\t  xyz") for _ in range(rnd.randrange(90)))
    if k == 2: return rnd.choice([None, True, 1.5, b"xy", ""])
    if k == 3: return "word " * rnd.randrange(20)
    if k == 4: return tuple(make(n - 1) for _ in range(rnd.randrange(4)))
    if k == 5: return set(rnd.sample(range(10**9), rnd.randrange(12)))
    if k in (6, 7): return {rnd.choice(["key", "a longer key", "z", 5 * "é"]) + str(i): make(n - 1) for i in range(rnd.randrange(5))}
    return [make(n - 1) for _ in range(rnd.randrange(8))]
for i in range(400):
    v = make(4)
    pprint.pprint(v, width=rnd.choice([80, 80, 40, 20, 5, 1]), indent=rnd.choice([1, 1, 2, 4, 0]), compact=rnd.random() < .4, depth=rnd.choice([None, None, 1, 2]))
    pprint.pp(v)

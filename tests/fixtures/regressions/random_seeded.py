# Seeded draws must match CPython's Mersenne Twister exactly, for every seed kind and method.
import random

seeds = [0, 1, 42, -7, 2**32 - 1, 2**32, 2**40 + 5, 2**62 + 12345, -(2**62), True, "", "hello", "ünïcode", b"bytes", b"\x00\x00ab"]
for s in seeds:
    random.seed(s)
    print(repr(s), random.random(), random.randint(1, 6), random.randrange(10), random.randrange(3, 100, 7))
    print(random.getrandbits(1), random.getrandbits(31), random.getrandbits(32), random.getrandbits(33), random.getrandbits(62))
    print(random.choice("abcdef"), random.choice([1, 2, 3]), random.choice(range(5, 500, 3)))
    xs = list(range(20))
    random.shuffle(xs)
    print(xs)
    print(random.sample(range(1000), 10), random.sample("abcdefghij", 4), random.sample([1, 2, 3, 4, 5, 6, 7], 7))
    print(random.sample(range(10**9), 30))
    print(random.choices("xyz", k=5), random.choices([1, 2, 3], weights=[1, 0, 5], k=4))
    print(random.choices(range(4), cum_weights=[0.5, 1.5, 1.5, 9], k=6))
    print(random.uniform(1, 10), random.uniform(2.5, -1), random.gauss(), random.gauss(5, 2), random.gauss(0, 1))
    print(random.normalvariate(1, 3), random.expovariate(2), random.randrange(-5, 5), random.randrange(50, 0, -3))
    print(random.randint(-(2**61), 2**61))

r = random.Random(123)
q = random.Random("abc")
print(r.random(), q.random(), r.randint(0, 100), q.choice("pqrs"), r.sample(range(50), 5))
r.seed(9)
print(r.random(), r.gauss(), r.gauss())
random.seed(5)
a = [random.random() for _ in range(700)]
print(sum(a), a[-1])

bad = [
    ("random.randint(3, 1)", lambda: random.randint(3, 1)),
    ("random.randrange(0)", lambda: random.randrange(0)),
    ("random.randrange(5, 5)", lambda: random.randrange(5, 5)),
    ("random.randrange(1, 9, 0)", lambda: random.randrange(1, 9, 0)),
    ("random.randrange(9, 1, 2)", lambda: random.randrange(9, 1, 2)),
    ("random.choice([])", lambda: random.choice([])),
    ("random.sample([1, 2], 3)", lambda: random.sample([1, 2], 3)),
    ("random.sample({1, 2}, 1)", lambda: random.sample({1, 2}, 1)),
    ("random.randint(1.5, 3)", lambda: random.randint(1.5, 3)),
    ("random.choices([1, 2], 2)", lambda: random.choices([1, 2], 2)),
    ("random.choices([1, 2], weights=[0, 0])", lambda: random.choices([1, 2], weights=[0, 0])),
    ("random.choices([1, 2], weights=[1])", lambda: random.choices([1, 2], weights=[1])),
    ("random.seed([1])", lambda: random.seed([1])),
    ("random.randrange(1, step=2)", lambda: random.randrange(1, step=2)),
]
for text, call in bad:
    try:
        call()
    except Exception as e:
        print(text, type(e).__name__, e)

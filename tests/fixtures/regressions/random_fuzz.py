# Many seeds and argument shapes, chosen by a fixed LCG, through every exact random method.
import random

state = 12345


def lcg(n):
    global state
    state = (state * 1103515245 + 12345) % 2**31
    return (state >> 4) * 65536 % n if n > 2**20 else (state >> 4) % n


lines = []
for case in range(400):
    kind = lcg(4)
    seed = [lcg(2**40) - 2**39, "s%d" % lcg(10**6), bytes([lcg(256) for _ in range(lcg(6))]), lcg(2**33)][kind]
    r = random.Random(seed)
    start = lcg(2000) - 1000
    stop = start + lcg(5000) + 1
    step = lcg(40) + 1
    n = lcg(3000) + 1
    k = lcg(min(n, 300) + 1)
    base = lcg(100)
    pop = range(base, base + n)
    weights = [lcg(50) / 7 for _ in range(lcg(8) + 1)]
    out = [
        r.randrange(start, stop),
        r.randrange(start, stop, step),
        r.randrange(stop, start, -step),
        r.randint(start, stop),
        r.getrandbits(lcg(63)),
        r.sample(pop, k)[:5],
        len(r.sample(pop, k)),
        r.choices(range(len(weights)), weights=weights, k=3) if sum(weights) else [],
        round(r.random(), 17),
        r.uniform(start, stop),
        r.gauss(start, step),
        r.expovariate(step),
    ]
    items = list(range(lcg(30)))
    r.shuffle(items)
    out.append(items)
    lines.append(repr(out))
print("\n".join(lines))

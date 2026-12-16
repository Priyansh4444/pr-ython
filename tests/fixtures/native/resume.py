# Compiled loops that meet something only the interpreter can go on with: ints past 64 bits, other
# types, unbound names. What is printed first rules out that CPython runs the script instead.
print("started", flush=True)

N = 3000
BIG = 2**40
P = 1000003


def over_range(a, b, step):
    t = n = 0
    for i in range(a, b, step):
        n += 1
        t += i * i * i
        t = t % 1000000007
    return t, n, i


def over_items(items):
    h = n = 0
    for v in items:
        n += 1
        h = (h * P * P + v) % 1000000007
    else:
        n = -n
    return h, n, v


def over_pairs(items):
    h = n = 0
    for i, v in items:
        if i % 3 == 0:
            n += 1
            if i % 2:
                h = (h * P * P + v) % 1000000007
                n += 1
            elif i % 5:
                n += 2
                h = (h * P * P - v) % 1000000007
            n += 3
        else:
            n -= 1
        n += 5
    return h, n, i, v


def effects(items):
    seen, h = [], 0
    for i, v in items:
        if i % 100 == 0:
            seen.append(i)
            h = (h * P * P * P + v) % 1000000007
            seen.append(h)
        h += 1
        if i % 1000 == 999:
            seen.append("behind")
    return seen[:9], len(seen), h


def once(items, at, what):
    t = n = 0
    for i, v in items:
        n += 1
        if i == at:
            t = t + (BIG + i) * (BIG + i) - (BIG + i) * (BIG + i)
            if what == 0:
                break
            if what == 1:
                return "returned", t, n, i
            if what == 2:
                continue
            n += 100
        t += v
    else:
        return "ended", t, n, i
    return "left", t, n, i


def inner_loops(n):
    t = k = 0
    for i, base in enumerate([1, 2, BIG] * n):
        k += 1
        for j in range(4):
            k += 1
            t += base * base * j
            t %= 1000000007
        while k % 7:
            k += 1
        t += k
    return t, k, i, j


def inner_effects(n):
    out, t = [], 0
    for i, base in enumerate([1, 2, BIG] * n):
        for j in range(4):
            if i % 500 == 0:
                out.append(j)
            t += base * base * j
            t %= 1000000007
    return t, out


def stores(xs, n):
    for i, v in enumerate(range(n)):
        xs[i % 5] = xs[i % 7] = v * 3
        xs[i % 11] += v * v * v * v * P
        xs[i % 11] %= 1000000007
    return xs


def twice(xs, n):
    t = 0
    for i in range(n):
        t = xs[i % 3] = t + 1
        t = xs[i % 4] = t + 1
    return t, xs


def counting(limit):
    i = t = 0
    while i * i * i < limit:
        i += 1
        t += i * i * i * i * i * i % 1000003
        if i == 2500:
            t += BIG * BIG
            t -= BIG * BIG
    else:
        t += 1
    return i, t


def tested(limit):
    i = 2**20
    while i * i * i < limit:
        i += 1000
    return i


def unbound(n, known):
    t = 0
    if known:
        late = 1
    for i, v in enumerate(range(n)):
        t += v
        if i > 1500:
            t += late
    return t


def other_items(xs):
    t = 0
    for i in range(len(xs)):
        t += xs[i] or 0
    return t


def last_resort(items):
    t = 0
    for i, v in items:
        t += v
    else:
        t = t * BIG * BIG
        t += 1
    return t


for repeat in range(3):
    print(over_range(0, N, 1), over_range(2**21 - 9, 2**21 + N, 1), over_range(2**22, 2**22 - N, -3))
    print(over_range(2**63 - 9 * N, 2**63 - 1, 7))
    ints = list(range(N))
    print(over_items(ints), over_items(tuple(ints)), over_items(range(N)), over_items({i: i for i in ints}))
    print(over_pairs(enumerate(ints)), over_pairs(zip(ints, ints)), over_pairs({i: -i for i in ints}.items()))
    print(over_pairs([(i, 7) for i in ints]), over_pairs(enumerate(ints, BIG)))
    print(effects(enumerate(ints)), effects(zip(ints, range(5, N))))
    for at in (0, 201, 1500, N - 1, N):
        for what in range(4):
            print(once(enumerate(ints), at, what), end=" ")
        print()
    print(inner_loops(900), inner_effects(900))
    print(stores(list(range(11)), N), twice([0, 1, 2, None], N), twice([0, 0, 0, 0], N))
    print(counting(5000**3), tested(2**66))
    print(unbound(1400, False), unbound(N, True))
    try:
        unbound(N, False)
    except UnboundLocalError as error:
        print(error)
    for odd in (None, 0.5, True, 2**70):
        for at in (3, 1700, N - 1):
            print(other_items([*ints[:at], odd, *ints[at:]]), end=" ")
    print(last_resort(enumerate(ints)), last_resort(zip(ints, [0.5] * N)))

# The variables of these loops are globals, and calls change their types.
total = kind = 0


def add(v):
    global total
    total += v * 0.5 if v % 1000 == 999 else v


for i, v in enumerate(range(N)):
    add(v)
    kind += 1
print(total, kind, i, v)

total = kind = 0
for v in range(N):
    kind += 1
    if v > 3:
        add(v)
    else:
        kind += 1
    kind += 2
print(total, kind, v)

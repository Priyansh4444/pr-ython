# Entries that go, come back and make room, next to everything that looks at their order.
import json

state = 12345


def rand(n):
    global state
    state = (state * 1103515245 + 12345) % 2**31
    return (state >> 8) % n


def digest(d):
    h = 0
    for k, v in d.items():
        h = (h * 31 + int(k) * 7 + v) % 1000003
    return h


def churn(keys, steps):
    d = {}
    log = []
    for step in range(steps):
        key = keys[rand(len(keys))]
        op = rand(12)
        if op < 4:
            d[key] = step
        elif op < 6:
            log.append(d.pop(key, -1))
        elif op == 6:
            if key in d:
                del d[key]
        elif op == 7 and d:
            log.append(d.popitem())
        elif op == 8:
            log.append(d.setdefault(key, step))
        elif op == 9 and d:
            first = next(iter(d))
            log.append((first, d.pop(first)))
        elif op == 10:
            d.update({keys[rand(len(keys))]: step, key: -step})
        elif step % 50 == 0:
            d = d.copy() if step % 100 else {k: v for k, v in d.items()}
        if step % 97 == 0:
            log.append((len(d), digest(d), list(d)[:3], list(reversed(d))[:3], list(d.values())[-2:]))
    print(len(d), digest(d), str(log)[-300:])
    print(json.dumps({str(k): v for k, v in d.items()})[:80], json.dumps(d, sort_keys=True)[:80], str(d)[:80])
    return d


churn(list(range(40)), 4000)
churn(list(range(3000)), 9000)
a = churn([str(i) for i in range(300)], 6000)
b = dict(sorted(a.items()))
print(a == b, list(a) == list(b), {**a, "x": 1} == {**b, "x": 1}, a.keys() == b.keys(), len(a | b))

# Queues: from the front, from the back and in order.
q = {i: i * i for i in range(20000)}
total = 0
for i in range(0, 20000, 2):
    total += q.pop(i)
while len(q) > 10:
    total += q.pop(next(iter(q)))
print(total, q, min(q), max(q.values()))
while q:
    print(q.popitem(), end=" ")
print(q, next(iter(q), "none"))

# A cache that keeps the latest.
cache = {}
for i in range(20000):
    key = i * 7919 % 251
    if key in cache:
        cache[key] = cache.pop(key) + 1
    else:
        cache[key] = 0
    if len(cache) > 100:
        del cache[next(iter(cache))]
print(len(cache), digest(cache), list(cache.items())[:4])

s = set(range(20000))
for i in range(0, 20000, 3):
    s.discard(i)
    s.add(-i)
for i in range(1, 20000, 3):
    s.remove(i)
print(len(s), sum(s), sorted(s)[:5], 3 in s, -3 in s, s == set(sorted(s, reverse=True)))

# Dicts that change while a loop goes over them.
for change in ("grow", "shrink", "clear"):
    d = {i: i for i in range(5000)}
    seen = 0
    try:
        for k in d:
            seen += k
            if k == 4000:
                if change == "grow":
                    d[-1] = 0
                elif change == "shrink":
                    del d[0]
                else:
                    d.clear()
    except RuntimeError as error:
        print(change, seen, k, error, len(d))
d = {i: i for i in range(5000)}
for i in range(0, 5000, 5):
    del d[i]
print(sum(k * v for k, v in d.items()), sum(d), sum(v for v in d.values()), [k for k in d if k % 1000 == 1])
for k, v in d.items():
    if k == 4000 + 1:
        d.pop(k)
        break
print(k in d, len(d))

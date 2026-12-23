def quick(xs):
    if len(xs) < 2:
        return xs
    p = xs[len(xs) // 2]
    return quick([x for x in xs if x < p]) + [x for x in xs if x == p] + quick([x for x in xs if x > p])
seed = 7
data = []
for _ in range(90000):
    seed = (seed * 16807) % 2147483647
    data.append(seed % 100000)
q = quick(data)
s = sorted(data)
k = sorted(data, key=lambda v: (v % 100, -v))
pairs = sorted([(v % 1000, str(v)) for v in data])
print(q == s, k[:5], k[-3:], pairs[:3], pairs[-1])
def bubble(xs):
    n = len(xs)
    for i in range(n):
        for j in range(n - 1 - i):
            if xs[j] > xs[j + 1]:
                xs[j], xs[j + 1] = xs[j + 1], xs[j]
    return xs
print(bubble(data[:700])[:5])

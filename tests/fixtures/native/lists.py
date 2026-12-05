# Reads, writes, negative and boolean indices, len() and augmented stores.
xs = [0] * 3000
for i in range(len(xs)):
    xs[i] = i * 3 - 7
total = 0
for i in range(3000):
    total += xs[-1 - i] * xs[i % 5] + xs[True]
    xs[i] += 1
print(total, xs[0], xs[-1], len(xs))

# Float and bool lists, including the sieve and a dot product.
fs = [float(i) / 3 for i in range(4000)]
gs = [1.5] * 4000
dot = 0.0
for k in range(len(fs)):
    dot += fs[k] * gs[k]
    gs[k] = dot / (k + 1)
print(dot, gs[-1])
n = 20000
sieve = [True] * (n + 1)
sieve[0] = sieve[1] = False
i = 2
while i * i <= n:
    if sieve[i]:
        for j in range(i * i, n + 1, i):
            sieve[j] = False
    i += 1
print(sum(sieve))


# Lists rebound inside a loop, and aliases seeing each other's stores.
def lcs(a, b):
    prev = [0] * (len(b) + 1)
    for i in range(1, len(a) + 1):
        cur = [0] * (len(b) + 1)
        for j in range(1, len(b) + 1):
            if a[i - 1] == b[j - 1]:
                cur[j] = prev[j - 1] + 1
            else:
                cur[j] = max(prev[j], cur[j - 1])
        prev = cur
    return prev[-1]


print(lcs("ACGTTGCAAT" * 40, "TGCAACGTTA" * 40))
alias = xs
for i in range(2000):
    alias[i] = i
    total += xs[i]
print(total)

# A list that grows inside the loop: len() sees every append.
grow = [1, 2]
k = 0
while len(grow) < 3000:
    grow.append(grow[-1] + grow[-2] % 7)
    k += grow[k % len(grow)]
print(k, grow[-1])

# A global list read and written from a function's loop.
table = [0] * 2500


def fill(m):
    acc = 0
    for i in range(m):
        table[i] = i % 11
        acc += table[i // 2]
    return acc


print(fill(2500), table[2499])

# Index errors raised from native code.
def oob(m):
    ys = [0] * 1500
    for i in range(m):
        ys[i] = ys[i - 1] + 1
    return ys[-1]


for m in (1500, 1600):
    try:
        print(oob(m))
    except IndexError as e:
        print("write", e)
try:
    zs = [1] * 1200
    for i in range(1300):
        total += zs[i]
except IndexError as e:
    print("read", e, total)

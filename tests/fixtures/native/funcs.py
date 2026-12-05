def fact(n):
    if n <= 1:
        return 1
    return n * fact(n - 1)
def gcd(a, b):
    while b:
        a, b = b, a % b
    return a
def collatz(n):
    steps = 0
    while n != 1:
        n = n // 2 if n % 2 == 0 else 3 * n + 1
        steps += 1
    return steps
def avg(a, b):
    return (a + b) / 2
def first_over(limit):
    for i in range(1000000):
        if i * i > limit:
            return i
    return -1
best = 0
g = 0
s = 0.0
for i in range(1, 20000):
    best = max(best, collatz(i))
    g += gcd(i, 360)
    s += avg(i, i + 1)
print(best, g, s, fact(20), first_over(10**9))

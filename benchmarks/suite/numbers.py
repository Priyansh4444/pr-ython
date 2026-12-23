# %% int_loop
total = 0
for i in range(1_000_000):
    total += i * i % 7
print(total)
# %% float_loop
x = 0.0
for i in range(500_000):
    x = x * 0.999 + i / 3.0
print(x)
# %% nested_loops
count = 0
for a in range(1, 300):
    for b in range(a, 300):
        c = a * a + b * b
        if int(c ** 0.5) ** 2 == c:
            count += 1
print(count)
# %% while_collatz
longest = 0
for start in range(1, 12_000):
    n, steps = start, 0
    while n != 1:
        n = n // 2 if n % 2 == 0 else 3 * n + 1
        steps += 1
    longest = max(longest, steps)
print(longest)
# %% sieve
n = 400_000
sieve = bytearray([1]) * (n + 1)
for i in range(2, int(n ** 0.5) + 1):
    if sieve[i]:
        sieve[i * i :: i] = bytes(len(range(i * i, n + 1, i)))
print(sum(sieve) - 2)
# %% big_integers
a, b = 0, 1
for _ in range(20_000):
    a, b = b, a + b
print(len(str(a)), pow(3, 5000, 10 ** 60 + 7))
# %% matrix
n = 70
a = [[i * j % 10 for j in range(n)] for i in range(n)]
b = [[(i + j) % 10 for j in range(n)] for i in range(n)]
c = [[sum(a[i][k] * b[k][j] for k in range(n)) for j in range(n)] for i in range(n)]
print(sum(map(sum, c)))
# %% math_functions
import math
print(sum(math.sin(i) * math.sqrt(i) + math.floor(i / 7) for i in range(200_000)))
# %% statistics
import statistics, random
random.seed(1)
values = [random.gauss(50, 10) for _ in range(20_000)]
print(statistics.mean(values), statistics.median(values), statistics.stdev(values), statistics.quantiles(values, n=4))
# %% random_numbers
import random
random.seed(7)
print(sum(random.randint(1, 6) for _ in range(100_000)), random.sample(range(1000), 5), random.choice("abc"))
# %% bits
seen = 0
for i in range(200_000):
    seen ^= (i << 3 | i >> 2) & 0xFFFF
    seen += bin(i).count("1") + i.bit_length()
print(seen)
# %% decimal
from decimal import Decimal
total = Decimal(0)
for i in range(1, 30_000):
    total += Decimal(i) / Decimal("3.7")
print(total)
# %% fractions
from fractions import Fraction
print(sum((Fraction(1, i) for i in range(1, 300)), Fraction(0)).limit_denominator(1000))

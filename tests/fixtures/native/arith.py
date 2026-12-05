import math
t = 0
for i in range(-3000, 3000):
    t += i // 7 - i % 7 + (-i) // 3 + (-i) % -3 + abs(-i) + min(i, 5) + max(i, 3, 9) + (i & 12) - (i | 5) + (i ^ 3) + i ** 2 + (~i)
print(t)
f = 0.0
for i in range(1, 3000):
    f += 1.0 / i + math.sqrt(i) + i / 3 - float(i) * 0.5 + int(i * 0.25) + math.floor(i / 7) + (i % 2.5) + 2.0 ** 3
print(f, -f, f * 1e300 * 1e10, 0.1 + 0.2)
b = True
c = 0
for i in range(3000):
    b = b and i < 10000
    c += True + (i > 5) + (b & True) + (not i)
print(b, c, b * 2)
import math
m = 0
for i in range(3000):
    v = (i - 1500) * 0.37
    m += math.floor(v) + math.ceil(v) + math.trunc(v) + int(v) + int(-v) + (i - 1500) // 4 + (i - 1500) % 4
    m += math.sqrt(abs(v)) + math.fabs(v)
print(m)

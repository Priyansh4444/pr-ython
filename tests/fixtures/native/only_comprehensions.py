"""No loop and no function, so only the comprehensions can be compiled."""
import math

n = 12
a = [[i * j % 10 for j in range(n)] for i in range(n)]
b = [[(i + j) % 10 for j in range(n)] for i in range(n)]
print([[sum(a[i][k] * b[k][j] for k in range(n)) for j in range(n)] for i in range(n)])
print(sum(math.sin(i) * math.sqrt(i) + math.floor(i / 7) for i in range(3000)))
print(len({x * x % 101 for x in range(2000)}), {k: k << 2 for k in range(300)}[299])
print([y for x in range(40) for y in range(x) if x * y % 7 == 3][:20])
print(max(x % 97 for x in range(1000)), any(x > 998 for x in range(1000)))

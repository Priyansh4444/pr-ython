x = 0
for i in range(3000):
    x += i
    if i == 2500:
        x = x / 2
print(x)
v = None
for i in range(3000):
    v = i
print(v)
def k(n):
    return n * 2
r = 0
for i in range(3000):
    r += k(i) + k(1.5)
print(r)

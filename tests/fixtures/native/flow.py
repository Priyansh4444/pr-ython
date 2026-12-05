y = 0
for i in range(5000):
    y += 1 if i % 2 else 2
    if i > 4500:
        break
else:
    y = -1
print(y, i)
z = 0
for i in range(5000, 0, -3):
    z = (z * 10 + i) % 1000003
print(z, i)
n = 0
w = 0
while n < 10000:
    n += 1
    if n % 3 == 0:
        continue
    w += n
    for j in range(3):
        if j == 2:
            break
        w -= j
else:
    w += 1000000
print(n, w, j)
s = 0
for i in range(2000):
    for k in range(i % 5):
        s += k
    else:
        s += 1
print(s)

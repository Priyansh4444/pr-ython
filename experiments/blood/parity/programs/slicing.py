a = list(range(10))
s = "abcdefghij"
t = tuple(a)
print(a[:], a[2:5], a[-3:], a[::2], a[::-1], a[8:2:-2], a[20:30], a[-100:3], a[5:2])
print(s[2:5], s[-3:], s[::2], s[::-1], s[8:2:-2], s[:-1], s[1:-1:3])
print(t[2:5], t[::-3], t[-1], a[-1], s[-2])
b = a[:]
b[2:4] = [20, 30, 40]
print(b, len(b))
b[::2] = [0] * len(b[::2])
print(b)
del b[1:3]
print(b)
b[len(b):] = [1, 2]
b[:0] = ["x"]
print(b)
del b[::2]
print(b)
del b[0]
print(b)

n = 2000
s = [True] * (n + 1)
s[0] = s[1] = False
for i in range(2, int(n ** 0.5) + 1):
    if s[i]:
        for j in range(i * i, n + 1, i): s[j] = False
p = [i for i, v in enumerate(s) if v]
print(len(p), p[:10], p[-3:], sum(p))
t = bytearray(5) if False else [0] * 5
print(t)

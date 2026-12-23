def is_pal(s):
    return s == s[::-1]
def caesar(s, k):
    out = []
    for ch in s:
        if "a" <= ch <= "z":
            out.append(chr((ord(ch) - 97 + k) % 26 + 97))
        else:
            out.append(ch)
    return "".join(out)
count = 0
for i in range(1200000):
    if is_pal(str(i)):
        count += 1
t = "the quick brown fox jumps over the lazy dog " * 60
for k in range(1, 140):
    t = caesar(t, k)
def digits(n):
    acc = ""
    for i in range(n):
        acc += f"{i % 97:02d}"
    return acc
acc = digits(500000)
print(count, t[:44], len(acc), acc.count("42"), acc[-10:])

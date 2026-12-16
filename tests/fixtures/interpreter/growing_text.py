# Strings that grow in place must not change the others that had the same text.
text = ""
kept = []
for i in range(400):
    if i % 50 == 0:
        kept.append(text)
    text += str(i % 10)
    text = text + "é" if i == 200 else text + "."
print(len(text), text[-5:], [len(part) for part in kept], kept[1][:9], text.isascii(), kept[2].isascii())


def local(n):
    s = "ab"
    other = s
    for i in range(n):
        s += "cd"
        if i == 3:
            alias = s
        if i == 5:
            s += s
            s = s + s
    return s, other, alias


print(local(8), local(4)[2])


def outer():
    s = ""

    def add(x):
        nonlocal s
        s += x
        return s

    first = add("x")
    for i in range(5):
        add("yé"[i % 2])
    return first, s, [add("z") for _ in range(3)]


print(outer())


def rebinds():
    global text
    text = "other"
    return "!"


before = text
text += rebinds()
print(text == before + "!", len(text))
text = text + (text := "new")
print(len(text), text[-4:])

s = t = "shared"
s += "1"
t = t + "2"
print(s, t, {s: 1, t: 2})
key = "k"
counts = {key: 0}
key += "ey"
counts[key] = 1
key += "s"
print(counts, key)
for make in (lambda: s + 1, lambda: 1 + s):
    try:
        s = make()
    except TypeError as e:
        print(e)
try:
    s += 1
except TypeError as e:
    print(e)
try:
    s = s + None
except TypeError as e:
    print(e)
print(s, len(s))
words = ["a", "bb"]
for w in words:
    w += "!"
    w = w + "?"
print(words, w)
b = b"a"
c = b
b += b"b"
print(b, c)
wide = "日" * 300
for i in range(3):
    wide += "a" if i else "本"
    print(len(wide), wide[300], wide[-1], wide.find("a"))

# Dicts that outgrow being searched entry by entry, with holes on the way.
for size in (7, 8, 9, 17):
    d = {i: str(i) for i in range(size)}
    for i in range(0, size, 2):
        del d[i]
    d.update({i: "new" for i in range(size // 2, size + 2)})
    print(d, 1 in d, 2 in d, d.get(size), d.pop(1, None), list(d)[-1], d.popitem(), len(d))
    d[1] = d.copy()
    print(len(d), len(d[1]), d == d[1], d.setdefault("x", []), [k for k in d if k in d[1]])
d = {1: "int", "1": "str", (1,): "tuple", None: 0, 2.0: "two"}
d[True] = "bool"
d[2] = "int two"
print(d, d[1.0], (1,) in d, (2,) in d)

"""Items and keys that names and constants spell out, which are looked up without evaluating them first."""
from collections import Counter, defaultdict

i, j, half, yes = 1, -1, 0.5, True
text, accents = "hello", "héllo"
row = [10, 20, 30]
if not text:
    missing = None
grid = {(r, c): r * 10 + c for r in range(4) for c in range(4)}

print(text[i], text[j], text[-5], accents[i], accents[j], row[i], row[j], row[yes], text[yes])
for get in (lambda: text[5], lambda: text[-6], lambda: accents[5], lambda: row[3], lambda: row[-4], lambda: text[half], lambda: row["a"]):
    try:
        print(get())
    except (IndexError, TypeError) as e:
        print(type(e).__name__, e)

# Equal numbers of any type are the same key, alone and in tuples.
d = {1: "one", 2.0: "two", "1": "text", (1, 2): "pair", (): "none", (1,): "single", (3, 0): "a", (3, 0, 0): "b"}
one, two, big = 1.0, 2, 2**64
d[big] = "big"
d[big, 1] = "big pair"
print(d[i], d[one], d[yes], d[two], d["1"], d[i, two], d[one, 2.0], d[yes, two], d[()], d[i,], d[big], d[big, i], d[3, 0], d[3, 0, 0])
print((i, two) in d, (one, two) in d, (two, i) in d, (i, two) not in d, (i, "x") in d, (3,) in d, (i + 1 - 1, 1 + i) in d)
print(d.get((i, two)), d.get((two, i)), d.get((two, i), "no"), d.get(i), d.get(7, one), d.get(text[0], text), d.get(i * 5 % 4))
for get in (lambda: d[two, i], lambda: d["x"], lambda: d[i + 8], lambda: d[-1], lambda: d[row], lambda: d[i, row], lambda: (i, row) in d, lambda: d.get(i, missing)):
    try:
        print(get())
    except (KeyError, TypeError, NameError) as e:
        print(type(e).__name__, e if isinstance(e, (KeyError, NameError)) else "")

print(sum((r + dr, c + dc) in grid for r, c in list(grid) for dr, dc in ((0, 1), (1, 0), (0, -1), (-1, 0))))
print(sum(grid.get((r + 1, c - 1), -1) + grid[(r, c)] for r, c in list(grid)))
print(set(grid) == {(r, c) for r in range(4) for c in range(4)}, (2, 3) in frozenset(grid), (9, 9) in set(grid))

# Changes in place.
n, x = 5, 2.5
row[i] += n
row[j] -= i
row[0] *= row[i]
row[n - 4] //= 4
row[2] %= 7
row[i] |= 8
row[i] ^= 3
row[i] &= 13
print(row)
row[0] = 2**62
row[0] += row[0]
row[0] *= 2
row[i] += x
row[2] = "a"
row[2] += "b"
row[2] *= 2
print(row)
try:
    row[2] += n
except TypeError as e:
    print(e)
try:
    row[7] += n
except IndexError as e:
    print(e)
counts, plain, seen = Counter(), {"a": 1, (1, 2): 0.5}, defaultdict(int)
for letter in "abracadabra":
    counts[letter] += 1
    seen[letter] += i
    seen[letter, i] -= 1
plain["a"] += n
plain[i, two] += x
plain["a"] -= x
plain[1, 2] *= 2.0
print(counts, dict(seen), plain)
try:
    plain["b"] += 1
except KeyError as e:
    print("KeyError", e)
row = [1, 2, 3]
row[0] += row[1] + row[2]
row[i] += row[i]
nested = {"a": {"b": 1}, "l": [[1, 2], [3, 4]]}
nested["a"]["b"] += 1
nested["l"][1][0] += row[0]
print(row, nested, -7 // 2, i - 8, (i - 8) // 2, (i - 8) % 3, (i - 8) & 5, (i - 8) % -3, 7 // -2)
minimum = -(2**63)
print(minimum // 1, minimum % 1, minimum // -1, minimum % -1)
for bad in (lambda: i // (i - 1), lambda: i % (i - 1)):
    try:
        bad()
    except ZeroDivisionError as e:
        print(e)

# Characters are shared, as equal text.
letters = list("banana")
print(letters, {c: letters.count(c) for c in sorted(set(letters))}, "a" in letters, letters[1] == letters[3], "ab"[0] + "b")
a, b = "k=v".split("=")
[c, e] = [b, a]
print(a, b, c, e)
for wrong in ("k", "k=v=w"):
    try:
        a, b = wrong.split("=")
    except ValueError as e:
        print(e)


class Place:
    def __init__(self, at):
        self.at = at

    def __getitem__(self, key):
        return self.at, key

    def __contains__(self, key):
        return key == (1, 2)


place = Place(3)
print(place[i, two], place[i], (i, two) in place, (two, i) in place)

rows = [(2, "a"), (1, "b"), (2, "c"), (1, "d")]
print(sorted(rows, key=lambda r: r[0]))
print(sorted(rows, key=lambda r: r[0], reverse=True))
calls = []
def key(row):
    calls.append(row[1])
    return row[0]
floats = [(0.0, "a"), (-0.0, "b"), (float("inf"), "c"), (-1.0, "d")]
floats.sort(key=key, reverse=True)
print(floats, calls)
print(sorted(["a", "é", "A", "α", "a"], reverse=True))
print(sorted([2.0, True, 2, False, -1.5], reverse=True))

x = "outside"
print([x * 2 for x in [1, 2, 3] if x > 1], x)
print(sorted({x for x in range(5) if x % 2}), x)
print({x: x + "!" for x in ("a", "b")}, x)
print([x for x in {"a": 1, "b": 2}], [x for x in "aé"], x)
print([(x, y) for x in range(3) for y in range(x)])
print([f() for f in [lambda: i for i in range(3)]])
items = [1, 2]
def append_during_iteration(item):
    if item == 1:
        items.append(3)
    return item
print([append_during_iteration(item) for item in items])

def record(n):
    calls.append(n)
    return n
calls.clear()
print(any(record(x) for x in range(4)), calls)
calls.clear()
print(all(record(x) for x in range(4)), calls)
calls.clear()
print(min((record(x) for x in range(3)), key=lambda x: record(-x)), calls)
calls.clear()
print(max((record(x) for x in range(3)), key=lambda x: record(-x)), calls)
calls.clear()
print(",".join(str(record(x)) for x in range(3)), calls)
calls.clear()
try:
    print(sum(record(x) for x in (1, "a", 3)))
except TypeError:
    print(calls)
calls.clear()
try:
    print(",".join(record(x) for x in ("a", 1, "c")))
except TypeError:
    print(calls)
g = (x for x in range(5))
print(any(g), next(g), sum(g))
try:
    len(x for x in range(3))
except TypeError as error:
    print(str(error))

for n in (1e16, 1e-5, 1e-4, 0.1 + 0.2, -0.0, float("inf"),
          -float("inf"), float("NaN"), 5e-324, 1.7976931348623157e308):
    print(repr(n), str(n), f"{n}", f"{n:}")
print([str(x) for x in (-1000000000, 0, 1000000000)], int("-9223372036854775808"))
print(float("  +0.3_5e+1_0  "), float("-1e-500"), int(" 1_024 "))
print(" \t\v\x1calpha \u3000beta \x1fgamma\n".split())
print("abc".startswith("a"), "abc".startswith(("z", "a"), 0, 2))
d = {"a": 1, 42: "answer"}
print("a" in d, d.get("a"), d.get("b", 3), d["a"], d.get(42.0))
texts = ["  Straße ", " βÉTA  ", " gamma"]
print([text.strip().lower() for text in texts])
print([f"{i}:{text[:4]}" for i, text in enumerate(texts, -1) if i != 0])
print(["<" + text.rsplit(" ", 1)[-1] + ">" for text in texts])
text = "ไม่มี"
try:
    print(text.rsplit(" ", 1)[1])
except IndexError as error:
    print(str(error))
rows = [{"score": 1.0, "ok": True}, {"ok": False, "score": 4.0},
        {"ok": True, "name": "c", "score": 2.0}]
print([row["score"] for row in rows])
print(sum(row["score"] for row in rows if row["ok"]))
counts = {}
for name in ("x", "y", "x"):
    counts[name] = counts.get(name, 2) + 3
print(counts)
print(sum(2 for text in texts if "a" in text), sum(-2 for text in texts if text.endswith(" ")))
print([n * 2 for n in (1, 2, "a", 3)])

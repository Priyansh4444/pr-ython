def update(counts, key, amount, start=0):
    counts[key] = counts.get(key, start) + amount


# Reuse one assignment site after hits, shifts, clear and replacement.
a = {"a": 3, "b": 7}
b = {"b": 10, "a": 20}
for dst in (a, b, a, b):
    for key in ("a", "a", "b", "a", "Ω", "Ω", "z"):
        update(dst, key, 2)
    del dst["a"]
    update(dst, "b", -2)
    update(dst, "a", 5, 11)
    print(dst)
a.clear()
update(a, "b", 2)
print(a)

for n in (2**63 - 1, -2**63, True, 0.5):
    a = {"x": n}
    update(a, "x", 1)
    a["x"] = a.get("x", 10) - 2
    print(a)
for item in [{"k": "ok"}, {"k": "ok"}, {"k": "changed"}]:
    b[item["k"]] = b.get(item["k"], 1) - 3
print(b)
b["k"] = b.get("z", 9) + 2
b["other"] = a.get("x", 0) + 1
print(b)
try:
    update(b, [], 2)
except TypeError:
    print("bad key", b)


class Custom:
    def get(self, key, default):
        print("get", key, default)
        return 40

    def __setitem__(self, key, value):
        print("write", key, value)


update(Custom(), "new", 2)

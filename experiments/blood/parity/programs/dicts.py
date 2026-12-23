d = {"a": 1, "b": 2}
d["c"] = 3
print(d, len(d), d["a"], d.get("z"), d.get("z", 0), "a" in d, 1 in d)
print(list(d.keys()), list(d.values()), list(d.items()), d.keys(), d.values(), d.items())
print(d.pop("a"), d.pop("zz", None), d.setdefault("q", []), d.setdefault("b", 9), d)
d.update({"b": 20, "n": 1}); d.update(x=5); print(d)
del d["n"]; print(d.popitem(), d)
for k, v in d.items(): print(k, v)
print({1: "a", 1.0: "b", True: "c"}, {**d, "z": 1}, d | {"b": 0}, dict([("k", 1)]), dict(a=1), dict(zip("ab", [1, 2])))
print({k: v for k, v in zip("abc", range(3)) if v}, {"a": 1} == {"a": 1.0}, {"a": 1, "b": 2} == {"b": 2, "a": 1})
e = {(1, 2): "t", None: "n", 2.5: "f"}
print(e[(1, 2)], e[None], e[2.5], dict.fromkeys("ab", 0), dict.fromkeys([1, 2]))
big = {i: i * i for i in range(1000)}
for i in range(0, 1000, 2): del big[i]
for i in range(0, 10): big[i] = -i
print(len(big), sum(big), sum(big.values()), list(big)[:5], list(big)[-6:])
print(sorted(d), list(reversed(d)), max(d, key=lambda k: len(k)), d.copy() is d)

d = {1: 1, 2: 2}
try:
    for k in d: d[k + 10] = 0
except RuntimeError as e: print(e)
s = {1, 2}
try:
    for k in s: s.add(k + 10)
except RuntimeError as e: print(e)
for bad in (lambda: list(5), lambda: [x for x in None], lambda: dict([1]), lambda: dict(["abc"]), lambda: sum(["a"]), lambda: "".join([1]), lambda: "a".join(5), lambda: max([]), lambda: min(), lambda: range(1, 2, 0), lambda: range("a"), lambda: sorted(5), lambda: int([]), lambda: float([]), lambda: "ab".split(""), lambda: isinstance(1, 5), lambda: next([]), lambda: abs("a"), lambda: round("a"), lambda: divmod(1, 0), lambda: "a" * "b", lambda: [1] * 1.5, lambda: {}.pop("x"), lambda: set().pop(), lambda: {}.popitem(), lambda: set().remove(3), lambda: ~1.5, lambda: 1 in 5, lambda: 5 in "abc", lambda: 1 << -1, lambda: pow(2, 3, 0), lambda: "%d" % "a", lambda: "%s %s" % (1,), lambda: "%s" % (1, 2), lambda: "{} {}".format(1), lambda: f"{'a':d}", lambda: f"{1.5:d}", lambda: f"{1:s}", lambda: chr(1114112), lambda: list.append([]), lambda: print(foo=1), lambda: len(), lambda: len(1, 2)):
    try: print("ok", bad())
    except Exception as e: print(type(e).__name__, "|", e)

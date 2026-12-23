print((lambda *a, **k: (a, k))(1, 2, x=3), (lambda x: lambda y: x - y)(5)(3), list(map(lambda x: x ** 2, filter(lambda x: x % 2, range(6)))))
ops = {"add": lambda a, b: a + b, "mul": lambda a, b: a * b}
print({k: f(3, 4) for k, f in ops.items()}, sorted(ops, key=lambda k: ops[k](1, 5)))
print((lambda x, y=2: x * y)(4), [f(2) for f in (abs, str, bool, float, lambda z: -z)])
key = {"b": 1, "a": 1, "c": 0}
print(sorted(key, key=key.get), max(key, key=key.get), sorted(key.items(), key=lambda p: (p[1], p[0])), list(map(len, ["a", "bb"])), list(map(int, "123")), sum(map(int, str(12345))))
print(list(map(str.upper, ["a", "b"])), "|".join(map(str, (1, 2.0, None))), list(zip(*[(1, 2), (3, 4)])))

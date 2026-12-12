# Exercise collisions, resize, duplicate insertions and the numeric hash modulus.
values = set()
for item in (100, 92, -1, -2, 1.5, -0.0, 8, 16, 24, 32, 0, 2**61, 1e300, 1e-300):
    values.add(item)
    print(list(values), values)
values.clear()
for i in range(150):
    values.add(128 * i - 3)
print(list(values))
mixed = set()
for item in (1, 6, "hello", 0.25):
    mixed.add(item)
print(any(isinstance(v, str) or v != v for v in mixed))
print(all(v == v for v in mixed))
x = float("nan")
y = float("nan")
mixed.add(x)
mixed.add(y)
mixed.add(x)
print(len(mixed), sorted(mixed, key=repr))

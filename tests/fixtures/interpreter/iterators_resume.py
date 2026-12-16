# zip, enumerate, map, filter and classes with __next__ ask their sources again after the end
# or an error.
a = iter([1, 2, 3])
z = zip(a, [])
print(next(z, None), next(z, None), list(a))

m = map(int, ["1", "x", "3"])
for _ in range(4):
    try:
        print(next(m, "end"))
    except ValueError as error:
        print(error)


class Pauses:
    n = 0

    def __iter__(self):
        return self

    def __next__(self):
        self.n += 1
        if self.n % 3 == 0:
            raise StopIteration
        return self.n


c = iter(Pauses())
e = enumerate(c)
f = filter(None, c)
print(list(e), list(e), list(f), list(zip(c, c)), list(c), list(c))

# The items of tuples that are unpacked at once.
d = {"a": 1, "b": 2, "c": 3}
print({v: k for k, v in d.items()}, [k * v for k, v in d.items()], {k: v for k, v in zip("abca", range(9))})
for i, (k, v) in enumerate(d.items()):
    print(i, k, v)
for i, pair in enumerate(zip("ab", [1, 2], (3, 4))):
    print(i, pair)
for head, *rest in zip("ab", [1, 2], (3, 4)):
    print(head, rest)
same = iter(range(7))
print([(x, y) for x, y in zip(same, same)], list(same))
for wrong in (lambda: [x for x, y in zip("ab")], lambda: [x for x, y, w in enumerate("ab")]):
    try:
        wrong()
    except ValueError as error:
        print(error)
try:
    for k, v in d.items():
        d[k * 2] = v
except RuntimeError as error:
    print(error, d)
slots = [0, 0]
for slots[0], slots[1] in zip([1, 2], [3, 4]):
    print(slots)

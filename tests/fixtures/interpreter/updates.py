# Direct updates must behave like ordinary statements on guard failure.
data = [0, 0, 0]
total = True
errors = []
for i, v in enumerate([True, 2**63 - 1, 8.25, "bad", None, -3.0]):
    try:
        total += v
    except TypeError:
        errors.append(("add", i))
    try:
        data[i] = v
    except IndexError:
        errors.append(("store", i))
    print(total, type(total), data)
print(errors)
if False:
    missing = 0
try:
    data[0] = missing
except NameError:
    print(data)


def local(n):
    out = [0, 0]
    acc = 4
    for x in (n, False, 0.25):
        acc -= x
        acc *= acc
        out[True] = acc
    try:
        acc += 3
    except TypeError:
        print("failed")
    else:
        out[-2] = acc
    finally:
        print(out)
    return acc


print(local(7))


class Counter:
    def __add__(self, other):
        print("called", other)
        return other


c = Counter()
try:
    c += 42
except TypeError:
    print("unexpected")
print(c)

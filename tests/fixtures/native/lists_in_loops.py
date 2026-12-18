"""Short lists made in loops are new each time, whatever they hold and wherever they go."""
from collections import defaultdict


class Box:
    def __init__(self):
        self.items = None


def plain(n):
    x, word, kept = None, "wide text", []
    for i in range(n):
        x = [i, word]
        if i % 1000 == 0:
            kept.append(x)
    x.append("end")
    return x, kept


def nested(n):
    rows, table, groups, box = [], {}, defaultdict(list), Box()
    for i in range(n):
        rows.append([i, i * 0.5, "name"])
        table[i % 7] = [i, i % 3 == 0]
        groups[i % 5].append([i])
        box.items = [box, i]
        table.setdefault("x", []).append([])
    rows[0].append(None)
    table[0] += [1]
    same = any(a is b for a, b in zip(table["x"], table["x"][1:]))
    return rows[:2], rows[-1], table[0], table[6], len(table["x"]), same, groups[4][-1], box.items[0] is box, box.items[1]


def aliases(n):
    a = b = [0]
    out = []
    for i in range(n):
        b = a
        a = [i, b]
        if i % 900 == 5:
            a = [a, a]
            out.append(a[0] is a[1])
            a = [1]
    return out, len(a), b[0]


def indexed(n):
    pair, total = [1, 2], 0
    for i in range(n):
        pair = [i, total]
        total += pair[0] - pair[1] % 3
        pair[1] = i
    return pair, total


def unset(n):
    out = []
    for i in range(n):
        try:
            if i == n - 1:
                del late
            elif i == 0:
                late = 3
            x = [i, late]
        except NameError as error:
            out.append(str(error))
    return x, out


def captured(n):
    base = 5
    for i in range(n):
        x = [base, i]
    return x, (lambda: base)()


print(plain(5000))
print(nested(5000))
print(aliases(5000))
print(indexed(5000))
print(unset(5000))
print(captured(5000))
x = None
for i in range(3000):
    x = [i, x if i % 100 else None][:1]
    y = [x, i]
print(x, y)
try:
    s = set()
    for i in range(3000):
        s.add(i if i < 2500 else [i])
except TypeError:
    print(len(s))

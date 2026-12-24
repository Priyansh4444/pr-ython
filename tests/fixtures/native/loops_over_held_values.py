"""Loops over what objects hold, and over slices, nested in other loops."""


class Node:
    def __init__(self, name, children=()):
        self.name = name
        self.children = list(children)
        self.pair = (self.children, [name])
        self.count = 0


def pairs(items):
    met = []
    for i, a in enumerate(items):
        for b in items[i + 1 :]:
            a[0] += b[1]
            b[1] -= 1
        for b in items[:i]:
            met.append(b[2])
        for b in items[-2:-1]:
            b[0] += 1
    return items, len(met)


def visits(nodes):
    seen = []
    for node in nodes:
        for child in node.children:
            child.count += 1
            seen.append(child.name)
        for part in node.pair:
            seen.append(len(part))
    return len(seen), [one for one in seen[:4]]


def grows(rows):
    total = 0
    for row in rows:
        for one in row:
            if len(row) < 5:
                row.append(["new", 1])
            total += one[1]
    return total, [len(row) for row in rows]


def grows_elsewhere(node, times):
    total = 0
    for _ in range(times):
        for child in node.children:
            child.count += 1
            if child.count == 3:
                node.children.append(Node("late"))
            total += child.count
    return total, len(node.children)


def shrinks(rows):
    out = []
    for row in rows:
        for one in row:
            out.append(one[0])
            if len(row) > 3:
                row.pop()
    return len(out), out[:9]


def numbers(rows):
    total = 0
    for row in rows:
        for one in row["items"]:
            total += one
    return total


def zipped(rows):
    total = 0
    for row in rows:
        for one, (at, two) in zip(row["a"], enumerate(row["b"], 2)):
            one[0] = at
            total += two[0] + at
        else:
            total += 1
        for one in row["a"]:
            if one[0] == 3:
                break
            total += one[0]
        else:
            total -= 1
    return total, rows[-1]


def attempt(f, *args):
    try:
        print(f(*args))
    except Exception as error:
        print(type(error).__name__, error)


def record(i):
    return {"a": [[i], [i + 1]], "b": ([1], [2], [i])}


for n in (1, 2, 300):
    print(pairs([[i, i * 2, "x"] for i in range(n % 40)]))
    leaves = [Node(f"leaf{i}") for i in range(4)]
    print(visits([Node("n", leaves[: i % 5]) for i in range(n)]), [leaf.count for leaf in leaves])
    print(grows([[["a", i], ["b", 2]] for i in range(n)]))
    print(grows_elsewhere(Node("root", leaves), 20))
    print(shrinks([[[i, j] for j in range(i % 9)] for i in range(n)]))
    print(numbers([{"items": [i, 1]} for i in range(n)]))
    print(zipped([record(i) for i in range(n)]))
    attempt(visits, [Node("n", leaves) for _ in range(n)] + [Node("bad", [1])])
    attempt(numbers, [{"items": [i, 1]} for i in range(n)] + [{"items": (1.5, 2)}, {"items": range(3)}, {"items": 4}])
    attempt(zipped, [record(i) for i in range(n)] + [{"a": {1: 2}, "b": []}, {"a": iter([[7]]), "b": "xyz"}])
    attempt(zipped, [record(i) for i in range(n)] + [{"a": [[1]], "b": 5}])
    attempt(pairs, [[i, 1, 2] for i in range(n % 40)] + [(1, 2, 3), [4, 5, 6]])
    attempt(pairs, tuple([i, 1, 2] for i in range(n % 40)))

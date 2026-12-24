"""Items of objects that a loop reads and sets: records, rows and lists in variables."""
from collections import defaultdict


def records(rows):
    total = 0.0
    names = []
    for row in rows:
        row["count"] += 1
        row["total"] = row["price"] * row["count"]
        total += row["total"]
        if row["count"] % 2:
            names.append(row["name"])
    return total, names


def bodies(items, steps):
    for _ in range(steps):
        for one in items:
            place = one[0]
            speed = one[1]
            place[0] += speed[0] * 0.5
            place[1] -= speed[1] * 0.25
            speed[-1] = place[0] - place[1]
    return items


def types_change(rows):
    seen = []
    for row in rows:
        row[0] += 1
        seen.append(row[0])
        row[1] = row[0]
    return seen, rows


def attempt(f, *args):
    try:
        print(f(*args))
    except Exception as error:
        print(type(error).__name__, error)


def last(rows):
    total = 0
    for row in rows:
        row[1] = 7
        total += row[2]
    return total


def setting(rows):
    for row in rows:
        row[0] = "x"
        row["b"] = 1
    return rows


def aliased(n):
    a = [1, 2]
    rows = [a, a, [3, 4], a]
    for _ in range(n):
        for row in rows:
            row[0] += row[1]
            row[1] = a[0] % 7
    return rows


def counted(words):
    table = defaultdict(int)
    holder = [table]
    for word in words:
        one = holder[0]
        one[word] += 1
        one["all"] += len(word)
    return dict(table)


def nested(n):
    tree = {"a": {"b": [1, 2, {"c": 0}]}, "n": 0}
    for i in range(n):
        tree["a"]["b"][2]["c"] += i
        tree["n"] = tree["a"]["b"][2]["c"] % 10
        tree["a"]["b"][i % 2] = tree["n"]
    return tree


def itself(n):
    a = [0, 0]
    rows = [a]
    for i in range(n):
        for row in rows:
            row[1] = row
            row[1] = i
            row[0] = row[1]
    return rows


def swaps(rows):
    for row in rows:
        row[0], row[1] = row[1], row[0]
        row[2] = (row[0], row[1])
    return rows


for _ in range(3):
    print(records([{"name": f"n{i}", "price": i * 0.5, "count": i} for i in range(600)])[0])
    print(records([{"name": f"n{i}", "price": i, "count": i} for i in range(9)]))
    print(bodies([[[float(i), 1.0], [0.5, 2.0]] for i in range(4)], 300))
    print(aliased(200))
    print(counted(["a", "bc", "a", "all"] * 200))
    print(nested(500))
    print(itself(300))
    print(swaps([[i, i + 1, None] for i in range(300)])[-1])
    attempt(types_change, [[i, 0] for i in range(300)] + [[1.5, 2], [True, 0], [2**63 - 1, 0], ["x", 0]])
    attempt(last, [[1, 2, 3] for _ in range(300)] + [[4, 5]])
    attempt(last, [[1, 2, 3] for _ in range(300)] + [(4, 5, 6)])
    attempt(last, [[1, 2, 3] for _ in range(300)] + [{0: 1, 2: 5}])
    attempt(setting, [{0: i, "b": i} for i in range(300)] + [[1, 2]])
    attempt(records, [{"name": "a", "price": 1, "count": 1}] * 300 + [{"name": "b", "price": 2}])
    attempt(records, [{"name": "a", "price": 1, "count": 1}] * 300 + [{"name": "b", "price": "2", "count": 2}])

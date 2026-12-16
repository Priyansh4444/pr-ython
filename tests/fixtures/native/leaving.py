# Loops that end by returning or raising what only the interpreter can make.


def tokens(text):
    out = []
    cur = ""
    for at, c in enumerate(text):
        if c.isalnum():
            cur += c
        elif c == "$":
            return out[:2], cur, at
        elif c == "#":
            return {"text": cur, "at": at}
        elif c == "%":
            return cur
        elif c == "~":
            raise ValueError(f"unexpected {c!r} at {at}")
        elif cur:
            out.append(cur)
            cur = ""
    return len(out), at


body = "let x1 = 22; " * 100
for end in ("", "ab$", "cd#", "ef%", "gh~"):
    try:
        print(tokens(body + end))
    except ValueError as e:
        print("error:", e)


def nested(rows, limit):
    total = 0
    for i, row in enumerate(rows):
        for j in range(len(row)):
            total += j
            if total == limit:
                return [i, j, row]
            assert total < 60000, ("too much", i, j)
        if total == limit + 1:
            return
    return total


rows = [[1, 2, 3, 4]] * 5000
for limit in (4, 4002, 4003, -1):
    print(nested(rows, limit))
print(nested(rows * 1, 29999))
try:
    print(nested(rows * 3, -5))
except AssertionError as e:
    print(e.args)


def search(n, want):
    for i in range(n):
        if i * i == want:
            return i, "found"
        if i * i > want and want % 2:
            raise KeyError(want) from None
    return None


print(search(5000, 4000000), search(5000, -2))
try:
    search(5000, 4000001)
except KeyError as e:
    print("KeyError", e)


def generated(text):
    return (
        "".join(c for c in text if c != "a"),
        sorted(c for c in text if c > "b"),
        list(i * 2 for i in range(1500))[-3:],
        tuple((c, i) for i, c in enumerate(text))[-2:],
        sorted(set(c for c in text)),
        dict((i, c) for i, c in enumerate(text) if i % 400 == 0),
        frozenset(i % 3 for i in range(2000)) == {0, 1, 2},
    )


made = generated("abcd" * 350)
print(made[0][:8], len(made[0]), made[1][::100], made[2:])
try:
    "".join(i for i in range(1500))
except TypeError as e:
    print(e)
try:
    print(list(10 // (1200 - i) for i in range(1500)))
except ZeroDivisionError as e:
    print(e)

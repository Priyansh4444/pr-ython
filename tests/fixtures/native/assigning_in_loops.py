"""Loops that assign what is no number, or numbers that only the interpreter can work out."""


class Node:
    def __init__(self, value, after=None):
        self.value = value
        self.next = after


def parse(i):
    return i if i % 7 else str(i)


def tuples(n):
    last = None
    total = 0
    for i in range(n):
        last = (i, "k")
        total += i % 3
    print(last, total)


def unpacking(n):
    pair = (3, "word")
    rows = [(i, i * 0.5, str(i)) for i in range(50)]
    a = b = None
    total = 0
    x = y = z = 0
    for i in range(n):
        a, b = pair
        x, y, z = rows[i % 50]
        total += x
        (c, d), e = (i, a), b
        total += c + d
    print(a, b, total, x, y, z, c, d, e)


def numbers_from_calls(n):
    size = len("".join(["a"]))
    total = 0
    text = "some words here"
    for i in range(n):
        size = len(text.split()) + i % 2
        total += size * 2
    print(size, total)


def changing_types(n):
    value = 1
    seen = []
    total = 0
    for i in range(n):
        value = parse(i)
        if i % 100 == 0:
            seen.append(value)
        total += i
    print(value, total, seen[:20], type(value).__name__)


def changes_once(n):
    value, total = 1, 0
    for i in range(n):
        value = int("5") if i != n - 3 else "five"
        total += i
        if i > n - 3:
            total += 1000
    print(value, total)
    for i in range(n):
        value = int("5") if i < n // 2 else 2.5
        total += value
    print(value, total)


def walking(n):
    head = None
    for i in range(n):
        head = Node(i, head)
    total = 0
    node = head
    while node is not None:
        total += node.value
        node = node.next
    print(total, node)


def swapping(n):
    items = list(range(n))
    for i in range(n // 2):
        items[i], items[n - 1 - i] = items[n - 1 - i], items[i]
    print(items[:5], items[-5:], sum(items))
    names = ["a", "b", "c"]
    first, second = "x", "y"
    for i in range(n):
        first, second = second, first
        names[0], names[2] = names[2], names[0]
    print(first, second, names)


def bubble(items):
    items = list(items)
    for i in range(len(items)):
        for j in range(len(items) - 1 - i):
            if items[j] > items[j + 1]:
                items[j], items[j + 1] = items[j + 1], items[j]
    print(items[:8], items == sorted(items))


def annotated(n):
    total: int = 0
    for i in range(n):
        label: str = "n" + str(i)
        size: int = len(label)
        total += size
    print(label, size, total)


def order_matters(n):
    """What an assignment reads is from before it, and later statements see it."""
    previous = current = ("start",)
    matches = 0
    for i in range(n):
        previous = current
        current = (i // 2,)
        if previous == current:
            matches += 1
    print(previous, current, matches)


def failing(n):
    done, value = 0, 0
    try:
        for i in range(n):
            done += 1
            value = int("12x"[: 2 + (i == n - 5)])
            done += 1
    except ValueError as error:
        print(error, done, value, i)
    try:
        for i in range(n):
            left, right = (i, i) if i < n - 4 else (i,)
            done += left
    except ValueError as error:
        print(error, done, left, right, i)
    pair = None
    try:
        for i in range(n):
            pair = (i, 10 // (n - 6 - i))
            done += 1
    except ZeroDivisionError as error:
        print(error, done, pair, i)


def unbound(n):
    for i in range(n):
        if i == n - 2:
            late = ("late", i)
        elif i == n - 1:
            print(late)
    try:
        for i in range(n):
            if i == n - 1:
                print(never)
            if i > n:
                never = "x"
    except UnboundLocalError as error:
        print(type(error).__name__, i)


def captured(n):
    last = None
    show = lambda: last
    for i in range(n):
        last = (i,)
    print(show())


def best(words):
    longest, size, chosen = "", 0, None
    for word in words:
        if len(word) > size:
            longest, size = word, len(word)
            chosen = word
    print(longest, size, chosen)


def restored(n):
    a, b, total = 0, 1, 0
    for i in range(n):
        a, b = b, (a + b) % 1000
        c = d = (a, b)
        total += a
    print(a, b, c, d, c is d, total)


for _ in range(2):
    tuples(1500)
    unpacking(1500)
    numbers_from_calls(1500)
    changing_types(1500)
    changes_once(1500)
    walking(1500)
    swapping(1500)
    bubble((i * 7919) % 101 for i in range(90))
    annotated(1500)
    order_matters(1500)
    failing(1500)
    unbound(1500)
    captured(1500)
    best([w * (i % 9) for i, w in enumerate(["ab", "c", "def"] * 300)])
    restored(1500)

# The same at module level, where the variables are global.
state, count, size = "idle", 0, 0
pair = (1, "two")
for i in range(1500):
    state = ("run", i)
    number, word = pair
    size = len(str(i))
    count += size + number
print(state, count, size, number, word)


def helper(x):
    return x + 1


value = 0
for i in range(1500):
    value = helper(value)
    if i == 1400:
        helper = lambda x: x + 2
        marker = ("changed", i)
print(value, marker)
for row in range(40):
    for column in range(40):
        cell = (row, column)
        size = len(str(cell))
        count += size
print(cell, size, count)


def unpacked(n):
    rows = [(i, str(i), None) for i in range(20)]
    pair, words, total = (1, 2.5), ["a", "bc"], 0
    for i in range(n):
        a, b = pair
        first, second = words
        a, pair = b, pair
        pair = (i, i * 0.5)
        words, c = (words, i)
        total += b
    print(a, b, first, second, pair, words, c, total)
    for i in range(n):
        pair = (i, i) if i < n - 5 else (i, "odd")
        a, b = pair
        total += i
    print(a, b, total)
    pair = [1, 2]
    try:
        for i in range(n):
            if i == n - 5:
                pair = (1, 2, 3)
            total += 1
            a, b = pair
    except ValueError as error:
        print(error, total, a, b)
    a, b, c = 1, "two", 3.5
    for i in range(n):
        a, b, c = b, c, a
        if i % 2:
            a, b = b, a
    print(a, b, c)


def comparisons(n):
    kinds = ["add", "sub", "mul", "é", ""]
    kind, other, node, total = "add", "sub", None, 0
    here = there = Node(1)
    same = False
    for i in range(n):
        if kind == "add":
            total += 1
        elif kind != other:
            total += 2
        if kind < other or "mul" <= kind:
            total += 10
        same = kind == other
        if node is None:
            total += 100
        if here is there and node is not here:
            total += 1000
        kind, other = other, kind
        if i % 50 == 0:
            kind = kinds[i // 50 % 5]
            node = here if i % 100 else None
        if i == n - 20:
            there = Node(1)
        if i == n - 10:
            kind = "x"
        if i == n - 1:
            other = None
    print(total, same, kind, other)
    try:
        for i in range(n):
            if i == n - 5:
                kind = 5
            total += kind < "zz" if i % 2 else 0
            kind, total = kind, total + 1
    except TypeError as error:
        print(error, total, i)


def characters(text):
    """What a loop takes for a character before it finds that the interpreter assigns it."""
    counts, c = {}, "_"
    for i in range(len(text)):
        c = text[i]
        counts[c] = counts.get(c, 0) + 1
    print(sorted(counts.items()), c)


for text in ("abé " * 400, "ab c" * 400, "é"):
    characters(text)


for _ in range(2):
    unpacked(1500)
    comparisons(1500)

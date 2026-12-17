"""Hot loops that fill, search and empty lists, dicts and sets by key."""

from collections import Counter, OrderedDict, defaultdict


def numbers(n):
    d, s, out = {}, set(), []
    totals, groups, counts = defaultdict(int), defaultdict(list), Counter()
    for i in range(n):
        k = (i * 7) % 50
        d[k] = d.get(k, 0) + 1
        if k in s:
            out.append(i)
        else:
            s.add(k)
        if (i, k) in s:
            out.append((i, k))
        s.add((k, i % 3))
        totals[k] += i
        groups[k].append(i)
        counts[k] += 1
    for i in range(n):
        if i % 3 == 0 and i in out[:5]:
            out.append(i)
        if i in s:
            s.discard(i)
        if i in d:
            del d[i]
        d[i % 9] = i
        if len(s) > 3 and len(d) < 100:
            d[i % 77, 1] = i * 1.5
        d.pop(i % 5, None)
    return d, sorted(map(str, s)), len(out), out[:20], totals, groups[3][:5], counts


def words(text):
    counts, seen, order, lengths = {}, set(), [], OrderedDict()
    for w in text.split() * 40:
        if w in counts:
            counts[w] += 1
        else:
            counts[w] = 1
        if w not in seen:
            seen.add(w)
            order.append(w)
        lengths.setdefault(len(w), []).append(w)
    return counts, order, {n: len(found) for n, found in lengths.items()}


def stack():
    pending, total = [1], 0
    while pending:
        x = pending.pop()
        total += x
        if x < 30000:
            pending.append(x * 2)
            pending.append(x * 3)
    return total


def grid(n):
    seen, steps = set(), {}
    for r in range(n):
        for c in range(n):
            if (r, c) not in seen and (c, r) not in seen:
                seen.add((r, c))
                steps[r, c] = steps.get((r - 1, c), 0) + steps.get((r, c - 1), 1)
    return len(seen), steps[4, 9], max(steps.values())


def types_change(n):
    d, big = {}, {"a": 1}
    for i in range(n):
        d[i % 5] = i if i < n - 9 else str(i)
        big["a"] = big["a"] * 3 % (1 << 70) if i > n // 2 else i
    total = 0
    for i in range(5):
        for j in range(n):
            if j in d and d[j] != i:
                total += j
    return d, big, total


def aliases(n):
    a = [1, 2, 3]
    b, total = a, 0
    for i in range(n):
        b.append(i)
        a[0] += 1
        total += a[-1] + b[len(a) - 2] + len(b)
        if len(a) > 40:
            a = b = [i, i, i]
    return total, a


def errors(n):
    def missing(d):
        for i in range(n):
            d[i] += 1

    def gone(s):
        for i in range(n):
            s.remove(i)

    def empty(items):
        for _ in range(n):
            items.pop()

    def grows(d):
        for k in d:
            d[k + 1000] = k

    full = range(n // 2)
    for f, x in (
        (missing, dict.fromkeys(full, 1)),
        (gone, set(full)),
        (empty, list(full)),
        (grows, dict.fromkeys(full, 1)),
        (missing, OrderedDict((i, 1) for i in full)),
    ):
        try:
            f(x)
        except (KeyError, IndexError, RuntimeError) as error:
            print(type(error).__name__, error, len(x))


def weird_keys(n):
    d, s = {}, set()
    nan = float("nan")
    for i in range(n):
        d[i % 3 == 0] = i
        d[i % 4 + 0.0] = i
        d[None] = i
        s.add(nan)
        s.add(i * 0.5)
        try:
            d[[i]] = 1
        except TypeError as error:
            message = type(error).__name__
    return d, len(s), nan in s, 3 in s, message


print(numbers(400))
print(words("the cat sat on the mat and the cat ran"))
print(stack(), grid(40), types_change(600), aliases(500))
errors(400)
print(weird_keys(300))
print(Counter({"a": 1.5, "b": 2, "c": True, "d": 1 << 70}), Counter({"a": (1, 2), "b": (1, 3)}).most_common(1))
print(Counter({"a": 1, "b": "x"}))

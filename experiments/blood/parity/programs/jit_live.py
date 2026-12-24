"""A value that machine code computes and only an f-string, a slice or a `try` reads, before the next one replaces it."""


def rare(n):
    seen = []
    x = y = 0
    for i in range(n):
        x = i * 3 + 1
        y = i * 0.5
        z = i % 7 == 3
        if i % 97 == 50: seen.append(f"{x} {y} {z}")
    return seen


def sliced(n):
    seen = []
    row = list(range(20))
    for i in range(n):
        lo = i % 11
        hi = lo + 3
        if i % 89 == 60: seen.append(row[lo:hi])
    return seen


def tried(n):
    seen = []
    for i in range(n):
        d = i % 5
        q = i * 2
        if i % 101 == 80 or i == 1000:
            try: q = q // d
            except ZeroDivisionError as e: q = str(e)
            seen.append(q)
    return seen


print(rare(2000))
print(sliced(2000))
print(tried(2000))

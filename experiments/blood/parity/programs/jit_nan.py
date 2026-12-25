"""NaN and infinity in every comparison, as a value and as a branch either way."""
nan = float("nan")
inf = float("inf")


def compare(xs, y):
    n = [0] * 12
    for x in xs:
        if x == y: n[0] += 1
        if x != y: n[1] += 1
        if x < y: n[2] += 1
        if x <= y: n[3] += 1
        if x > y: n[4] += 1
        if x >= y: n[5] += 1
        if not x == y: n[6] += 1
        if not x != y: n[7] += 1
        if not x < y: n[8] += 1
        if not x >= y: n[9] += 1
        a = x == y
        b = x != y
        n[10] += a
        n[11] += b
    return n


def spin(x, y):
    """The loop goes on, or ends, by the comparison itself."""
    n = 0
    while x != y:
        n += 1
        if n == 500: break
    while x == y:
        n += 1
        if n == 900: break
    return n


floats = [0.5, 1.5, nan, -0.0, inf, 1.5, nan, 2.0] * 100
print(compare(floats, 1.5), compare(floats, nan), compare(floats, 0.0), compare(floats, inf))
print(spin(1.5, 1.5), spin(nan, 1.5), spin(1.5, nan), spin(nan, nan), spin(2.0, 1.5))

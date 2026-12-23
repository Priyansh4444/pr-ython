import math


def curves(n, step):
    total = 0.0
    for i in range(1, n):
        x = i * step
        total += math.sin(x) + math.cos(x) - math.tan(x) + math.atan(x)
        total += math.exp(-x) + math.log(x) + math.log2(x) + math.log10(x)
        total += math.log(i) + math.sin(i) * math.exp(1)
    return total


print(curves(3000, 0.37), curves(500, 1e10), curves(500, 1e-300))
print(sum(math.sin(i) * math.sqrt(i) + math.floor(i / 7) for i in range(20_000)))


def until(function, start, step):
    x, count = start, 0
    try:
        while count < 5000:
            function(x)
            x += step
            count += 1
    except (ValueError, OverflowError) as error:
        return count, type(error).__name__
    return count, x


print(until(lambda x: math.exp(x), 0.0, 1.5), until(lambda x: math.log(x), 90.0, -0.25))


def grown():
    x = 0.0
    for i in range(1000):
        x = math.exp(i)
    return x


def logs():
    total = 0.0
    for i in range(400, -1, -1):
        total += math.log(i)
    return total


def infinite():
    x = 1.0
    seen = []
    for i in range(300):
        x *= 1e10
        seen.append(math.atan(x))
    try:
        for i in range(300):
            seen.append(math.sin(x))
    except ValueError as error:
        seen.append(str(error))
    return seen[-1], seen[-2], math.log(x), math.isnan(math.cos(math.nan))


for wrong in (grown, logs, infinite):
    try:
        print(wrong())
    except (ValueError, OverflowError) as error:
        print(type(error).__name__, error)

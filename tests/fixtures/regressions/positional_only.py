def plain(a, b=2, /):
    return a, b


def collects(a, /, b=3, **rest):
    return a, b, rest


def total(count, /, start):
    result = start
    for i in range(count):
        result += i
    return result


print(plain(1), plain(1, 5))
print(collects(1, a=2), collects(1, b=5, a=2, c=3))
print((lambda x, /, **rest: (x, rest))(1, x=2))
for wrong in (lambda: plain(a=1), lambda: plain(1, b=2), lambda: collects(a=1), lambda: total(count=1, start=2)):
    try:
        print(wrong())
    except TypeError as error:
        print(type(error).__name__)
print([total(n, start=n) for n in range(300)][-1])


def keyed():
    last = 0
    for n in range(300):
        last += total(n, start=last & 7)
    return last


print(keyed())

"""Subscripts that are not integers, or not ones that fit a machine word."""
HUGE = 2**70
for items in ([1, 2], (1, 2), "ab", b"ab", range(5)):
    for index in (HUGE, -HUGE, 5, -6, 1.5, "x", None):
        try:
            print(items[index])
        except (IndexError, TypeError) as error:
            print(type(items).__name__, type(error).__name__, error)

numbers = [1, 2]


def put():
    numbers[HUGE] = 1


def drop():
    del numbers[-HUGE]


def add():
    numbers[HUGE] += 1


def put_outside():
    numbers[2] = 1


for change in (put, drop, add, put_outside):
    try:
        change()
    except IndexError as error:
        print(change.__name__, error)
print(numbers, HUGE in numbers, numbers.count(HUGE))


def late(flag):
    if flag:
        value = 1
    try:
        print([value for _ in range(2)])
    except UnboundLocalError as error:
        print(type(error).__name__, error)
    try:
        print(list(value for _ in range(2)))
    except NameError as error:
        print(type(error).__name__, error)
    try:
        print({value: 1 for _ in range(2)}, {value for _ in range(2)})
    except NameError as error:
        print(type(error).__name__, error)


late(True)
late(False)

# The operator is wrong before the int is too large for it.
for combine in (lambda a, b: a << b, lambda a, b: a & b, lambda a, b: a | b, lambda a, b: a ^ b, lambda a, b: a * b):
    for pair in ((2**1100, 1.5), (1.5, 2**1100)):
        try:
            print(combine(*pair))
        except (TypeError, OverflowError) as error:
            print(type(error).__name__, error)

# Indexing module-level tuples of numbers from hot functions and loops.
VALUES = (11, 2, 3, 4, 5, 6, 7, 8, 9, 10, 10, 10, 10)
WEIGHTS = (0.5, 1.25, -2.0, 3.5)
FLAGS = (True, False, False, True)


def card(i):
    return VALUES[i % 13] + VALUES[-1 - i % 13]


def weight(i):
    return WEIGHTS[i % 4] * WEIGHTS[-(i % 4) - 1]


def flag(i):
    return FLAGS[i % 4] + FLAGS[True]


def at(i):
    return VALUES[i]


total = 0
mixed = 0.0
flags = 0
for i in range(3000):
    total += card(i) + VALUES[i % 13] * VALUES[(i * 7) % 13]
    mixed += weight(i) + WEIGHTS[i % 4]
    flags += flag(i)
print(total, mixed, flags)

errors = 0
for i in range(300):
    try:
        total += at(i % 30 - 15)
    except IndexError as error:
        errors += 1
        message = str(error)
print(total, errors, message)

hits = 0
for i in range(3000):
    if VALUES[i % 13] > 9 and WEIGHTS[i % 4] < 1:
        hits += 1
print(hits)

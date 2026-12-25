"""Shifts that lose bits. An interpreter without larger integers has to refuse the last one."""


def shift(x, most):
    out = last = 0
    for i in range(3000):
        out = x << i % most
        if i % most == most - 1: last = out
    return out, last


print(shift(1, 60), shift(-1, 60), shift(3, 59), shift(-5, 58))
print(shift(3, 63))

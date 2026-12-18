print("numbers runs", __name__)
TWO = 2


def total(n):
    s = 0
    for i in range(n):
        s += i * TWO
    return s

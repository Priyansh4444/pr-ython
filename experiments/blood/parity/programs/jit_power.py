"""Powers whose result is too large for a float, or no real number, in the middle of a loop that always had one."""


def power(xs, e):
    out = 0.0
    for x in xs: out = x ** e
    return out


def attempt(xs, e):
    try: return power(xs, e)
    except ArithmeticError as error: return type(error).__name__, str(error)


print(attempt([1.5, 2.5] * 400, 2.5), attempt([1.5, 2.5] * 400 + [1e200], 2.5), attempt([1.5, 2.5] * 400 + [0.0], -1.5))
print(attempt([1.5, 2.5] * 400 + [1e999], 2.5), attempt([1.5, 2.5] * 400 + [1e-200], 2.5), attempt([4.0] * 800 + [-0.0], 0.5))

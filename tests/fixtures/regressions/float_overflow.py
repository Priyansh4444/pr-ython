# The error of a float power has the arguments of an OSError.
for power in (lambda: 1e300**2, lambda: 10.0**400, lambda: pow(1e200, 2), lambda: 2.5**10000):
    try:
        power()
    except OverflowError as error:
        print(error, repr(error), error.args)
x = 1e300
try:
    x **= 3
except ArithmeticError as error:
    print(error.args[0] + 1, str(error))
for value in (float("nan"), float("inf"), 1e400, -(2.0**1000)):
    for convert in (int, round):
        try:
            print(convert(value) > 0)
        except (ValueError, OverflowError) as error:
            print(repr(error), error.args)

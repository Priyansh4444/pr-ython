"""Ints with floats in compiled code: rounding, exact comparisons, powers and errors."""
import math

LIMIT = 2**53
wide = [LIMIT - 2 + i for i in range(6)] * 2000 + [2**62, 2**63 - 1, -(2**63), 3]
floats = [0.1, 1.0, -2.5, 9007199254740992.0, 9007199254740994.0, 1e300, -0.0, 7.0] * 1500


def digest(values):
    """How many results there are, their exact sum and some of them."""
    return len(values), repr(sum(values)), [repr(v) for v in values[:9]], [repr(v) for v in values[-3:]]


def attempt(label, run):
    try:
        print(label, run())
    except Exception as error:
        print(label, type(error).__name__, error)


def arithmetic(ints, reals, k, r):
    attempt("int / int", lambda: digest([i / k for i in ints]))
    attempt("int / wide", lambda: digest([k / i for i in ints]))
    attempt("int * float", lambda: digest([i * r for i in ints]))
    attempt("float + int", lambda: digest([x + k for x in reals]))
    attempt("int - float", lambda: digest([k - x for x in reals]))
    attempt("float / int", lambda: digest([x / k for x in reals]))
    attempt("int / float", lambda: digest([k / x for x in reals if x]))
    attempt("by zero float", lambda: digest([k / x for x in reals]))
    attempt("by zero int", lambda: digest([k / (i - 3) for i in ints]))
    attempt("bool", lambda: digest([(i > k) * r + (i < k) / 2 for i in ints]))


def comparisons(ints, reals, r):
    for x in (9007199254740992.0, 9007199254740993.0, 9.223372036854775e18, 9.223372036854775807e18, -0.5, 1e400, r):
        print(x, [sum(1 for i in ints if i < x), sum(1 for i in ints if i <= x), sum(1 for i in ints if x < i)],
              [sum(1 for i in ints if i == x), sum(1 for i in ints if i != x), sum(1 for i in ints if x >= i)])
    for i in (LIMIT, LIMIT + 1, 2**63 - 1, 0):
        print(i, sum(1 for x in reals if x == i), sum(1 for x in reals if x < i), sum(1 for x in reals if i <= x))
    nan = math.nan
    print(any(x == nan for x in reals), all(x != nan for x in reals), any(i < nan for i in ints))


def powers(ints, reals, r):
    small = [x for x in reals if abs(x) < 1e16]
    attempt("square", lambda: digest([(x - r) ** 2 for x in small]))
    attempt("square float", lambda: digest([(x - r) ** 2.0 for x in small]))
    attempt("cube", lambda: digest([x**3 for x in small]))
    attempt("zeroth", lambda: digest([x**0 for x in reals]))
    attempt("root", lambda: digest([abs(i) ** 0.5 for i in ints]))
    attempt("root zero", lambda: digest([(i % 3) ** 0.5 for i in ints]))
    attempt("negative power", lambda: digest([(abs(x) + 1) ** -1.5 for x in small]))
    attempt("variable power", lambda: digest([1.5**x for x in small if x < 100]))
    attempt("overflow", lambda: digest([x**2 for x in reals]))
    attempt("zero to negative", lambda: digest([(x * 0) ** -1.0 for x in small]))
    attempt("negative base", lambda: sum(x**2 for x in small if x < 0))
    attempt("infinite", lambda: digest([(x * 1e400) ** 2 for x in small if x]))


for round in range(2):
    arithmetic(wide, floats, 3, 0.1)
    arithmetic(wide, floats, 7, 1.5)
    comparisons(wide, floats, 2.5)
    powers(wide, floats, 0.1)
pi = 0.0
for k in range(200000):
    pi += (-1) ** (k % 2) * 4 / (2 * k + 1)
print(repr(pi), repr(sum(1 / n**2 for n in range(1, 50000))), repr(sum((n + 0.5) ** 2 for n in range(20000))))
mean = sum(x for x in floats[:3]) / 3
print(repr(math.sqrt(sum((x - mean) ** 2 for x in floats if x < 100) / len(floats))))

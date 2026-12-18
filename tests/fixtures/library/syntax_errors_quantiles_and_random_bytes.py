"""The name SyntaxError, statistics.quantiles and random.randbytes."""
import random
import statistics

for make in (lambda: SyntaxError("bad thing"), lambda: SyntaxError(5)):
    try:
        raise make()
    except (ValueError, SyntaxError) as e:
        print(str(e), repr(e), e.args, e.msg, e.lineno, isinstance(e, Exception), type(e))
print(SyntaxError.__name__, issubclass(SyntaxError, Exception), issubclass(SyntaxError, ValueError))
try:
    int("x")
except SyntaxError:
    print("not this")
except ValueError as e:
    print(e)

rng = random.Random(7)
data = [rng.randrange(1000) for _ in range(101)]
for values in (data, data[:2], data[:3], [4], [1.5, 2.25, 9.0, 3.5], range(11), (n / 7 for n in data)):
    values = list(values)
    for parts in (1, 2, 3, 4, 10, 100):
        print(parts, statistics.quantiles(values, n=parts), statistics.quantiles(values, n=parts, method="inclusive"))
print(statistics.quantiles([3, 1, 2]), statistics.quantiles(iter([5, 1]), method="exclusive"))
for bad in (lambda: statistics.quantiles([]), lambda: statistics.quantiles([1, 2], n=0)):
    try:
        bad()
    except statistics.StatisticsError as e:
        print(e)

random.seed(3)
print([random.randbytes(n) for n in (0, 1, 2, 3, 4, 5, 8, 9, 33)], random.random())
print(rng.randbytes(16).hex(), rng.randbytes(n=3), rng.getrandbits(40))

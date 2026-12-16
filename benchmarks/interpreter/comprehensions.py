"""Time comprehensions over 300,000 numbers inside functions, in nanoseconds per item.

    python3 benchmarks/interpreter/comprehensions.py

Run it with each interpreter to compare. Every figure is the best of seven calls, so the
first call's compilation is left out; `first` is that first call, compilation included.
"""
import time

ints = list(range(300000))
floats = [n / 7 for n in ints]


def clamp(n, limit=10):
    return min(n, limit)


def sum_of_squares(xs, fs):
    return sum(x * x for x in xs)


def sum_of_calls(xs, fs):
    return sum(clamp(x) for x in xs)


def filtered_list(xs, fs):
    return [x * 2 + 1 for x in xs if x % 3 == 0]


def halves(xs, fs):
    return [x / 2 for x in xs]


def variance(xs, fs):
    mean = sum(fs) / len(fs)
    return sum((f - mean) ** 2 for f in fs) / len(fs)


def neighbours(xs, fs):
    return sum(xs[i] * xs[i - 1] for i in range(1, len(xs)))


def largest(xs, fs):
    return max(abs(x - 5) for x in xs)


def count_matches(xs, fs):
    return sum(1 for f in fs if f > 5)


def primes(xs, fs):
    return [n for n in range(2, 30000) if all(n % d for d in range(2, int(n**0.5) + 1))]


def strings(xs, fs):
    return [str(x) + "!" for x in xs]


def pairs(xs, fs):
    return [(x, f) for x, f in zip(xs, fs)]


def dictionary(xs, fs):
    return {x: f for x, f in zip(xs, fs)}


for run in (sum_of_squares, sum_of_calls, filtered_list, halves, variance, neighbours, largest, count_matches, primes,
            strings, pairs, dictionary):
    times = []
    for _ in range(7):
        start = time.perf_counter()
        run(ints, floats)
        times.append((time.perf_counter() - start) * 1e9 / len(ints))
    print(f"{run.__name__:16} best {min(times):7.1f}  first {times[0]:7.1f}")

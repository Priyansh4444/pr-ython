"""Comprehensions and reductions long enough to be compiled, and what makes compiled code give up."""
import math

N = 12000
ints = list(range(N))
floats = [x / 7 for x in ints]
flags = [x % 3 == 0 for x in ints]
triple = tuple(range(-5, 11000))
scale = 3
halves = [0.5, 1.5]


def show(label, value):
    if isinstance(value, list):
        value = (len(value), value[:3], value[-3:], {type(v).__name__ for v in value} == {type(value[0]).__name__} if value else None)
    print(label, type(value).__name__, value)


def attempt(label, run):
    try:
        show(label, run())
    except Exception as error:
        print(label, type(error).__name__, error)


def clamp(c, wide=False):
    return c if wide else min(c, 10)


def fails_late(x):
    return 1 // (x - 11990)


def lists(xs, fs, k):
    show("double", [x * 2 for x in xs])
    show("filter", [x * k + 1 for x in xs if x % 3 == 0 if x > 5])
    show("none pass", [x for x in xs if x < 0])
    show("floats", [f * 0.5 - k for f in fs])
    show("bools", [x % 2 == 0 for x in xs])
    show("branches", [x if x % 2 else -x for x in xs])
    show("call", [clamp(x) for x in xs])
    show("math", [math.sqrt(f) for f in fs])
    show("captured list", [fs[i] + xs[-i] for i in range(len(xs))])
    show("mixed result", [x / 2 if x % 2 else x for x in xs])
    show("down", [i * i for i in range(N, 0, -7)])
    show("step", [i for i in range(0, N * k, k)])


def reductions(xs, fs, bs, k):
    show("sum", sum(x * x for x in xs))
    show("sum floats", sum(f * 1.1 for f in fs))
    show("sum some floats", sum(f for f in fs if f > 100))
    show("sum no floats", sum(f for f in fs if f < -1))
    show("sum bools", sum(b for b in bs))
    show("count", sum(1 for x in xs if x % k == 0))
    show("any", any(x == 11999 for x in xs))
    show("any none", any(x < 0 for x in xs))
    show("all", all(x >= 0 for x in xs))
    show("all stops", all(x < 5 for x in xs))
    show("min", min(abs(x - 700) + k for x in xs))
    show("max", max((x * 37) % 1009 for x in xs))
    show("max floats", max(-f for f in fs))
    show("dot", sum(xs[i] * fs[i] for i in range(len(xs))))
    show("tuple", sum(t * t for t in triple))
    show("nested", sum(1 for n in range(2, 2500) if all(n % d for d in range(2, int(n**0.5) + 1))))
    show("nested captures", sum(sum(x * n + k for x in range(5)) for n in xs))
    show("square floats", sum((f - 3.5) ** 2 for f in fs) / len(fs))


for step in range(3):
    lists(ints, floats, step + 1)
    reductions(ints, floats, flags, step + 1)

# At module level the variables are globals, which may change between runs.
for scale in (2, 2.5, True, 10**15, 10**18):
    attempt("global scale", lambda: [x * scale for x in ints])
    show("global sum", sum(x * scale for x in ints))
show("module", [x * scale for x in ints if x > 11000])
show("primes", [n for n in range(2, 4000) if all(n % d for d in range(2, int(n**0.5) + 1))])

# Results too large for a machine word, at the first, a middle and the last item.
attempt("big items", lambda: [x * 2**50 for x in ints])
attempt("big sum", lambda: sum(x * 2**45 for x in ints))
attempt("big last", lambda: [(x // 11999) * 2**62 * 2 for x in ints])
attempt("edge range", lambda: [i for i in range(2**63 - 12001, 2**63 - 1)][-1])
attempt("edge range stops", lambda: sum(1 for i in range(2**63 - 12000, 2**63 - 1, 5)))

# Errors come from the same item as without compiling, and nothing of the list is left.
attempt("zero division", lambda: [1 // (x - 11000) for x in ints])
attempt("zero in call", lambda: sum(fails_late(x) for x in ints))
attempt("index", lambda: [ints[x + 1] for x in ints])
attempt("sqrt", lambda: [math.sqrt(11500 - x) for x in ints])
attempt("min empty", lambda: min(x for x in ints if x < 0))
attempt("max empty", lambda: max(f for f in floats if f < -1))
attempt("zero step", lambda: [x for x in range(0, N, scale * 0)])


def unbound(flag):
    if flag:
        late = 1
    return [x + late for x in ints]


attempt("bound", lambda: unbound(True))
attempt("unbound local", lambda: unbound(False))

# Lists that do not hold what their ends suggest.
odd = list(ints)
odd[6000] = 2.5
wide = list(ints)
wide[7000] = 10**30
gap = list(ints)
gap[5000] = None
for items in (odd, wide, gap, [], [1], [True] * N, floats, ints, odd):
    attempt("shifting double", lambda: [x * 2 for x in items])
    attempt("shifting sum", lambda: sum(x + 1 for x in items))
    attempt("shifting any", lambda: any(x == 11998 for x in items))
    attempt("shifting max", lambda: max(x + 0 for x in items))

# Not a number is itself, also after a trip through compiled code.
nan = float("nan")
specials = [1.0, nan, float("inf"), -0.0] * 3000
kept = [s for s in specials]
print(kept[1] is specials[1] or kept[1] != kept[1], [str(s) for s in kept[:4]], kept.count(1.0))
print([str(-s) for s in specials][:4], str(max(s for s in specials)), str(min(s for s in specials)))
print(str(sum(s for s in specials)), str(sum(-0.0 for s in specials)), sum(0.1 for s in specials))


# What a compiled expression calls can be replaced.
def rate(x):
    return x + 1


def total(xs):
    return sum(rate(x) for x in xs)


print(total(ints), total(ints))


def rate(x):
    return x + 2


print(total(ints))
rate = abs
print(total(ints))
sum_before = sum
sum = max
print(total(ints))
sum = sum_before
del sum
print(total(ints))

# Short sources, once compiled for long ones.
for size in (0, 1, 2, 3):
    print(total(ints[:size]), [clamp(x, True) for x in ints[:size]], any(x for x in ints[:size]))

text = "abcabc" * 2000
print(sum(1 for i in range(len(text)) if text[i] == "a"), sum(1 for i in range(1, len(text)) if text[i] == text[i - 3]))


def captured_text(text, xs):
    return sum(1 for i in range(len(text)) if text[i] == "b"), [len(xs) + x for x in xs][-1]


print(captured_text(text, ints), captured_text("é" * N + "b", ints), captured_text(text, floats))
counter = [0]


def effect(x):
    counter[0] += 1
    return x


print(sum(effect(x) for x in ints), counter, any(effect(x) > 50 for x in ints), counter)
consumed = (x for x in ints)
print(sum(x for x in consumed), sum(x for x in consumed))
it = iter(ints)
next(it)
print(sum(x for x in it), [x for x in it], list(x * 2 for x in range(3)))
print(sum((x for x in ints), 5), max((x for x in ints), default=0), max((x % 10 for x in ints), key=lambda v: -v))

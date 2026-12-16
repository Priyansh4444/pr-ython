# Builtins over generator expressions a few items long, which run without an iterator object.
class Card:
    def __init__(self, v, s):
        self.v = v
        self.s = s

    def high(self, limit=5):
        return self.v > limit

    def __bool__(self):
        print("bool", self.v)
        return self.v > 2

    def __add__(self, other):
        return Card(self.v + (other.v if isinstance(other, Card) else other), self.s)

    __radd__ = __add__

    def __lt__(self, other):
        return self.v < other.v


hand = [Card(v, s) for v, s in ((3, "h"), (9, "s"), (1, "h"), (6, "d"))]
for cards in (hand, hand[:1], hand[2:3], []):
    print(any(c.high() for c in cards), all(c.high(0) for c in cards), any(c.s == "d" for c in cards))
    print(sum(c.v for c in cards), sum(1 for c in cards if c.s == "h"), sum(c.v / 2 for c in cards if c.high(2)))
    print(sum(c.high() for c in cards), sum(c.v if c.high() else 0.5 for c in cards))
    for pick in (min, max):
        try:
            print(pick(c.v for c in cards), pick((c.s, c.v) for c in cards), pick(str(c.v) for c in cards))
        except ValueError as error:
            print(error)
print(any(c for c in hand), all(c for c in hand), sum(c for c in hand).v, min(c for c in hand).v, max(c for c in hand).v)
print(max((c.v, i) for i, c in enumerate(hand)), min(a.v * b.v for a in hand for b in hand if a is not b))
print(sum(a * b for a, b in zip([1, 2], [3, 4])), any(x == y for x in "abc" for y in "cde"), sum(x for x in ()))
print(sum(2**62 for _ in range(4)), sum(x for x in [1, 2.5, True, 3]), max(x for x in [1, 1.0, True]), any([] for _ in hand))
print(sum((x for x in [1, 2]), 10), sum([x] for x in ()) == 0, max((x for x in ()), default=7), any({x for x in [0]}))

# The generator stops where the builtin does, and reads its source as it goes.
seen = []


def look(x):
    seen.append(x)
    return x


print(any(look(x) > 1 for x in [0, 1, 2, 3]), seen)
source = iter([1, 0, 5, 6])
print(all(x for x in source), list(source))
items = [1, 2, 3]
print(sum(items.append(x) or x for x in items if len(items) < 8), items)


# Errors from each part, with generators inside generators and shadowed names.
def attempt(run):
    try:
        print(run())
    except Exception as error:
        print(type(error).__name__, error)


limit = 2
attempt(lambda: any(1 / x for x in [0]))
attempt(lambda: sum(x for x in ["a"]))
attempt(lambda: sum(x for x in [1, "a"]))
attempt(lambda: min(x for x in [1, "a"]))
attempt(lambda: all(x.v for x in [hand[0], None]))
attempt(lambda: any(x for x in 5))
attempt(lambda: sum(x.v for x in hand if x.y))
attempt(lambda: any(any(y > limit for y in x) for x in [[1], [2, 3]]))
attempt(lambda: max(sum(y for y in x) for x in [[1], [2, 3], []]))
attempt(lambda: [any(x > y for x in range(y, y + 2)) for y in range(3)])


def local(n):
    offset = n * 10
    total = sum(x + offset for x in range(n) if x != limit)
    offset = 0
    return total, any(offset == x for x in (1, 0)), max(len(str(x)) for x in [n, offset])


print(local(3), local(1), local(12))


def any(items):
    return "shadowed", list(items)


print(any(x for x in [1, 2]))

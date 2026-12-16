# Every way of lining arguments up with parameters, through each kind of callee.
log = []


def note(x):
    log.append(x)
    return x


def plain(a, b, c=3, d=4):
    return a, b, c, d


def rest(a, *more):
    return a, more


def named(a, *, k, z=9):
    return a, k, z


def every(a, b=2, *more, k=5, **others):
    return a, b, more, k, others


def only_rest(*more):
    return more


def only_named(**others):
    return others


print(plain(1, 2), plain(1, 2, 7), plain(1, b=2), plain(b=1, a=2), plain(1, 2, d=8), plain(d=1, c=2, b=3, a=4))
print(rest(1), rest(1, 2), rest(1, 2, 3, 4, 5), rest(a=1))
print(named(1, k=2), named(1, z=3, k=2), named(k=1, a=0))
print(every(1), every(1, 2, 3, 4), every(1, 2, 3, k=6, q=7), every(a=1, q=2, r=3), every(1, q=1, b=8))
print(only_rest(), only_rest(1), only_rest(1, 2), only_rest(1, 2, 3, 4), only_named(), only_named(b=1, a=2))
print(only_rest() is only_rest(), rest(1)[1] == ())

# Arguments run left to right, keywords after the positional ones before them.
print(every(note(1), note(2), note(3), q=note(4), k=note(5), r=note(6)), log)
log.clear()
print(plain(note(1), d=note(2), b=note(3)), log)
log.clear()

t, l, d = (1, 2), [3, 4], {"c": 5, "d": 6}
print(plain(*t), plain(*t, *l), plain(*t, **d), plain(1, *[2], **{"d": 0}), every(*t, *l, 5, x=1, **d))
print(only_rest(*range(3)), only_rest(*"ab"), only_rest(*{7: 8}), only_rest(*(x for x in l)), only_named(**d, e=1))


def wrapper(*args, **kwargs):
    return every(*args, **kwargs)


print(wrapper(1), wrapper(1, 2, 3, k=4, w=5))

# Collected arguments are new objects, and the caller's are left alone.
def change(*args, **kwargs):
    kwargs["new"] = args
    args += (9,)
    return args, kwargs


print(change(*l, **d), l, d)


def shared(item, into=[]):
    into.append(item)
    return into


print(shared(1), shared(2), shared(3, []), shared(4, into=[0]), shared(5))

# Wrong arguments: all are evaluated first, and nothing of the function runs.
for label, bad in {
    "few": lambda: plain(note("few")),
    "many": lambda: plain(1, 2, 3, 4, note("many")),
    "twice": lambda: plain(1, 2, a=note("twice")),
    "unknown": lambda: plain(1, 2, e=note("unknown")),
    "keyword only": lambda: named(1, note("keyword only")),
    "no keyword only": lambda: named(note("no keyword only")),
    "twice by star": lambda: every(1, **{"a": note("twice by star")}),
    "not a mapping": lambda: every(**{1: 2}),
    "not iterable": lambda: every(*5),
}.items():
    try:
        bad()
        print(label, "passed")
    except TypeError as error:
        print(label, type(error).__name__, log)
    log.clear()


# Parameters captured by inner functions, whichever way they got their value.
def captured(a, b=2, *c, d=4, **e):
    def inner():
        nonlocal a
        a += 1
        return a, b, c, d, e

    inner()
    return inner


print(captured(1)(), captured(1, 5, 6, d=7, z=8)(), captured(a=1, b=0)())
makers = [captured(i) for i in range(3)]
print([maker() for maker in makers], [maker() for maker in makers])


class Tool:
    size = 10

    def __init__(self, a, b=2, *more, k=3, **others):
        self.made = (a, b, more, k, others)

    def every(self, a, b=2, *more, k=3, **others):
        return self.size, a, b, more, k, others

    def short(self, a=1):
        return a

    @classmethod
    def build(cls, *args, **kwargs):
        return cls(*args, **kwargs).made

    @staticmethod
    def still(a, b=2):
        return a, b

    def __call__(self, *args, k=0):
        return args, k


tool = Tool(1)
print(tool.made, Tool(1, 2, 3, k=4, z=5).made, Tool(a=0).made, Tool(*t, **d).made)
print(tool.every(1), tool.every(1, 5, 6, k=7, z=8), tool.every(*t, *l, **d), tool.every(b=1, a=0))
print(Tool.every(tool, 1), Tool.every(tool, 1, k=2), Tool.build(1, 2, 3, z=4), tool.build(1), Tool.build(a=3))
print(tool.still(1), Tool.still(1, b=3), tool.still(b=1, a=2), tool.short(), tool.short(a=4))
bound, made, still = tool.every, Tool.build, tool.still
print(bound(1), bound(1, k=2), bound(*t), made(1, 2, 3), made(a=1), still(1), still(1, b=0))
print(tool(), tool(1, 2, k=3), tool(*l))
for bad in (
    lambda: Tool(),
    lambda: tool.short(1, 2),
    lambda: tool.short(b=1),
    lambda: tool.still(),
    lambda: Tool.build(),
    lambda: Tool.short(),
    lambda: bound(),
    lambda: tool(z=1),
):
    try:
        bad()
        print("passed")
    except TypeError as error:
        print(type(error).__name__)


class Strict:
    def __init__(self, v):
        if v:
            return v


for v in (0, 1):
    try:
        print(type(Strict(v)).__name__)
    except TypeError as error:
        print(error)


# Numbers alone can reach machine code, with or without all of the arguments.
def area(w, h=2, scale=1.5):
    total = 0
    for i in range(3):
        total += w * h * scale
    return total


print(sum(area(i) for i in range(300)), sum(area(i, 3) for i in range(300)), area(1, scale=2), area(1, h=True))
print([area(i, *([4] if i % 2 else [])) for i in range(4)])


def same(x):
    return x


print(same(x := 5), x, same([y * 2 for y in l]), list(same(y for y in l)), same(*[[1]]))


# A keyword-only parameter after *args is still missing however many positional arguments come.
def after(a, *rest, key, other=4):
    return a, rest, key, other


for call in (lambda: after(1, 2, 3), lambda: after(1, 2, 3, other=5), lambda: after(1, 2, 3, 4, key=5), lambda: after(1, key=2)):
    try:
        print(call())
    except TypeError:
        print("TypeError")


# The same keyword twice is an error even where **kw would take it, before later arguments run.
def collect(**kw):
    return kw


def noisy(x):
    print("noisy", x)
    return {"z": x}


for call in (
    lambda: collect(a=1, **{"a": 2}),
    lambda: collect(**{"a": 1}, **{"a": 2}, **noisy(3)),
    lambda: collect(a=1, **{"b": 2}, **noisy(4)),
    lambda: dict(a=1, **{"a": 2}),
    lambda: None.missing(noisy(5)) if collect() else None,
):
    try:
        print(call())
    except TypeError:
        print("TypeError")

nothing = None
try:
    nothing.lower(noisy(6))
except AttributeError as error:
    print(error)

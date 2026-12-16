# The ways a method is found: its place in the hierarchy, what hides it, and super().
class A:
    tag = "a"

    def who(self):
        return "A", self.tag

    def twice(self, x):
        return x * 2

    @classmethod
    def kind(cls):
        return cls.__name__, cls.tag

    @staticmethod
    def plain(x=1):
        return "plain", x

    @property
    def shown(self):
        return "shown " + self.tag


class B(A):
    tag = "b"

    def who(self):
        return ("B",) + super().who()

    @classmethod
    def kind(cls):
        return ("B",) + super().kind()

    @property
    def shown(self):
        return "B " + super().shown


class C(A):
    def who(self):
        return ("C",) + super().who()


class D(B, C):
    def who(self):
        return ("D",) + super().who()

    def twice(self, x):
        self, saved = x, super().twice(x)
        return self, saved


for obj in (A(), B(), C(), D()):
    for _ in range(2):
        print(obj.who(), obj.kind(), obj.plain(), obj.plain(x=2), obj.shown, obj.twice(3))
print(A.who(D()), super(B, D()).who(), D.kind(), A.kind(), D.plain(5))


# An attribute of the instance hides a method, however it got there.
def ways():
    one, two, three, four = B(), B(), B(), B()
    one.who = lambda: "assigned"
    setattr(two, "wh" + "o", lambda: "by name")
    three.plain = lambda x=0: ("own", x)
    three.kind = lambda: "own kind"
    for obj in (one, two, three, four, one):
        print(obj.who(), obj.plain(), obj.kind())


ways()


class Late:
    run = None

    def __init__(self, run):
        self.run = run


early = Late(lambda: "instance")
print(early.run())
Late.run = lambda self: "class"
print(early.run(), Late.run(early))
Late.extra = lambda self: "extra"
early.extra = lambda: "instance extra"
print(early.extra(), Late(len).extra())


class Root:
    def go(self):
        return "root go"


class Leaf(Root):
    go = 5


leaf = Leaf()
leaf.go = lambda: "leaf's own"
print(leaf.go(), Root.go(leaf))


# super() from a nested class, with a captured self, with keywords and in __init__.
class Base:
    def __init__(self, a, b=2, *rest, **named):
        self.got = a, b, rest, named

    def get(self, default=None, *, up=False):
        return self.got if not up else (default, self.got)


class Derived(Base):
    def __init__(self, a, extra, **named):
        super().__init__(a, extra, 3, **named)
        self.extra = extra

    def get(self, *args, **kwargs):
        inner = lambda: self.extra
        return super().get(*args, **kwargs), inner()


class Other(Derived):
    pass


class Last(Other):
    def __init__(self):
        super().__init__(1, extra=4, z=5)

    def get(self):
        return super().get(7, up=True)


print(Derived(1, 2).get(), Derived(1, 2, k=3).get(up=True), Last().get(), Last().extra)


class Plain:
    def __init__(self):
        super().__init__()
        self.made = True


print(Plain().made)


class Problem(Exception):
    def __init__(self, code):
        super().__init__("problem", code)
        self.code = code

    def describe(self):
        return f"{self.code}: {self.args}"


class Worse(Problem):
    def describe(self):
        return "worse " + super().describe()


try:
    raise Worse(3)
except Problem as error:
    print(error.describe(), error)


# Special methods, found in turn for classes that do and do not have them.
class Number:
    def __init__(self, n):
        self.n = n

    def __lt__(self, other):
        return self.n < other.n

    def __eq__(self, other):
        return isinstance(other, Number) and self.n == other.n

    def __len__(self):
        return self.n

    def __add__(self, other):
        return Number(self.n + (other.n if isinstance(other, Number) else other))

    def __getitem__(self, i):
        return self.n * i

    def __contains__(self, i):
        return i == self.n

    def __repr__(self):
        return f"N{self.n}"

    def __iter__(self):
        return iter(range(self.n))


class Flagged(Number):
    def __bool__(self):
        return self.n != 2

    def __gt__(self, other):
        return "greater"


numbers = [Number(3), Flagged(2), Number(0), Flagged(1), Number(2)]
for _ in range(2):
    print([bool(n) for n in numbers], [len(n) for n in numbers], sorted(numbers), min(numbers), max(numbers))
    print([a == b for a in numbers for b in numbers], [(a > b) for a in numbers for b in numbers if a is not b])
    print(numbers[0] + 1, numbers[0] + numbers[1], numbers[0][4], 3 in numbers[0], list(numbers[0]), 4 in numbers[0])
Number.twice = lambda self: self.n * 2
print([n.twice() for n in numbers])

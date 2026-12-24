"""Objects that compiled loops make, of classes whose `__init__` is part of the loop."""


class Point:
    kind = "point"

    def __init__(self, x, y=2):
        self.x = x
        self.y = y

    def moved(self, dx):
        return Point(self.x + dx, self.y)


class Chain:
    def __init__(self, before, name):
        self.before = before
        self.name = name
        self.notes = []


class Checked:
    def __init__(self, value):
        if value < 0:
            raise ValueError(f"negative {value}")
        self.value = value


class Single:
    def __init__(self, a):
        self.a = a


class Child(Point):
    def __init__(self, x):
        super().__init__(x, 5)
        self.z = x * 2


class Shown(Point):
    @property
    def area(self):
        return self.x * self.y


class Plain:
    pass


def walk(n):
    point = Point(0)
    for _ in range(n):
        point = point.moved(1)
    return point.x, point.y, type(point).__name__, hasattr(point, "new")


def chain(n):
    last = None
    for i in range(n):
        last = Chain(last, i)
        last.notes.append(i)
    names = []
    while last and len(names) < 4:
        names.append((last.name, last.notes))
        last = last.before
    return names


def checked(n):
    made = []
    try:
        for i in range(n):
            made.append(Checked(n - 3 - i))
    except ValueError as error:
        return len(made), str(error), made[-1].value
    return len(made)


def types_change(values):
    made = []
    for value in values:
        point = Point(value, value)
        made.append(point)
    return [(p.x, p.y) for p in made[-4:]], len(made)


def others(n):
    total = 0
    for i in range(n):
        single, child, shown, plain = Single(i), Child(i), Shown(i, 3), Plain()
        plain.i = i
        total += single.a + child.z + child.y + shown.area + plain.i
    return total


def replaced(n):
    """The class changes while the loop runs."""
    seen = []
    for i in range(n):
        if i == n - 2:
            Point.new = i
        if i == n - 1:
            Point.kind = Child
        point = Point(i)
        seen.append((point.x, point.y, hasattr(point, "new"), point.kind is Child))
    return seen[:2], seen[-3:]


def wrong(n):
    for i in range(n):
        point = Point(i)
        if i == n - 1:
            point = Point(i, 2, 3)
    return point


for n in (4, 700):
    print(walk(n), chain(n), checked(n), others(n))
    print(types_change([*range(n), 1.5, "a", None, [1]]))
    try:
        wrong(n)
    except TypeError as error:
        print(type(error).__name__)
print(replaced(600))

"""Loops that call methods of objects and functions with objects."""


class Point:
    scale = 2

    def __init__(self, x, y):
        self.x = x
        self.y = y
        self.hits = 0
        self.name = "p%d" % x
        self.other = None

    def get(self):
        return self.x

    def same(self, value):
        return value

    def dist(self, other, weight=2):
        """The squared distance."""
        dx = self.x - other.x
        dy = self.y - other.y
        return (dx * dx + dy * dy) * weight

    def sign(self):
        if self.x > self.y:
            return 1
        elif self.x < self.y:
            return -1
        return 0

    def add(self, value):
        self.x += value

    def hit(self, value):
        if value > self.hits:
            self.hits = value

    def both(self, value):
        self.x += value
        self.hits += 1

    def bump(self):
        self.hits += 1
        return self.hits

    def twice(self, value):
        return self.same(value) + self.same(value)

    def ratio(self, value):
        return 100 // (value - self.hits)

    def total(self, values):
        return sum(v for v in values)

    def scaled(self):
        return self.x * self.scale

    def me(self):
        return self

    def rename(self, name):
        self.name = name

    def nothing(self):
        pass

    def near(self):
        near = self.other
        return near.x - self.x


class Wide(Point):
    def get(self):
        return -self.x

    def add(self, value):
        self.x += value * 1000


class Special:
    def __getattr__(self, name):
        return lambda *args: name

    def __init__(self):
        self.x = 1


def norm(p, k=3):
    return p.x * k + p.y


def mark(p, value):
    p.hits = value


def simple(n):
    p, q = Point(3, 4), Point(6, 8)
    total = 0
    for i in range(n):
        total += p.get() + p.same(i) + p.sign() + p.dist(q) + p.dist(q, 1)
        p.add(1)
        q.hit(i % 100)
        p.both(i)
        total += p.bump() + p.twice(i) + p.scaled()
        p.nothing()
        p.me()
        p.rename("new")
    print(total, p.x, p.y, p.hits, q.hits, p.name)


def functions(n):
    p, q = Point(3, 4), Point(6, 8)
    total = 0
    for i in range(n):
        total += norm(p) + norm(q, i)
        mark(p, i)
        total += p.hits
    print(total, p.hits)


def mixed(points):
    total = 0
    names = []
    for p in points:
        total += p.get() * 2 + norm(p)
        p.add(1)
        if p.sign() > 0:
            names.append(p.name)
    print(total, len(names), names[:3], points[-1].x)


def comprehensions(points):
    print(sum(p.x for p in points), max(p.dist(points[0]) for p in points), sum(p.get() for p in points))
    print(len([p.name for p in points if p.sign() < 0]), [p.x * 2 for p in points][-3:])
    print(sorted({p.name: p.x for p in points}.items())[:2], any(p.x > 10**6 for p in points))


def failing(n):
    p = Point(1, 2)
    done = 0
    p.hits = n - 5
    try:
        for i in range(n):
            done += p.ratio(i)
    except ZeroDivisionError as error:
        print(error, done, i)
    q = None
    try:
        for i in range(n):
            if i == n - 3:
                p = q
            done += p.get()
    except AttributeError as error:
        print(error, done, i)
    p = Point(1, 2)
    try:
        for i in range(n):
            if i == n - 3:
                del p.x
            done += p.get()
            p.add(1)
    except AttributeError as error:
        print(error, done, i)
    p = Point(1, 2)
    try:
        for i in range(n):
            if i == n - 3:
                p.y = "text"
            done += norm(p)
    except TypeError as error:
        print(error, done, i)


def replaced(n):
    """The method is another one halfway."""
    p = Point(1, 2)
    total = 0
    for i in range(n):
        if i == n // 2:
            p.get = lambda: 1000
        total += p.get()
    print(total)
    p = Point(1, 2)
    old = Point.same
    for i in range(n):
        if i == n // 2:
            Point.same = lambda self, value: value * 10
        total += p.same(i) + p.twice(i)
    Point.same = old
    print(total)
    p = Point(1, 2)
    for i in range(n):
        if i == n // 2:
            p = Wide(p.x, 2)
        p.add(1)
        total += p.get()
    print(total, p.x)
    p = Point(1, 2)
    for i in range(n):
        if i == n // 2:
            p = Special()
            total += len(p.get())
            break
        total += p.get()
    print(total)


def growing(n):
    p = Point(2**62, 1)
    for i in range(n):
        p.add(2**61)
        if i > 20:
            p.both(p.scaled())
            p.x = 2**62
    print(p.x, p.hits)
    p = Point(1, 2)
    for i in range(n):
        p.add(0.5 if i > n - 10 else 1)
    print(p.x)


def linked(n):
    p, q = Point(1, 2), Point(5, 6)
    p.other, q.other = q, p
    total = 0
    for i in range(n):
        total += p.near() + p.other.get() + q.other.other.x
        p.other.add(1)
        p, q = q, p
    print(total, p.x, q.x)


def deep(n, k):
    if k:
        return deep(n, k - 1)
    p, total = Point(1, 2), 0
    for i in range(n):
        total += p.twice(i)
    return total


for _ in range(2):
    simple(1500)
    functions(1500)
    mixed([Point(i % 40, i % 30) for i in range(1500)])
    mixed([Point(1, 2) if i % 3 else Wide(i, 7) for i in range(1500)])
    comprehensions([Point(i % 40, i % 30) for i in range(1500)])
    comprehensions([Point(1, 2) if i % 3 else Wide(i, 7) for i in range(1500)])
    failing(1500)
    replaced(1500)
    growing(1500)
    linked(1501)
    print(deep(1500, 300))

p = Point(3, 4)
total = 0
for i in range(1500):
    total += p.get() + p.dist(p) + norm(p, i)
    p.add(i % 3)
    mark(p, i)
print(total, p.x, p.hits)

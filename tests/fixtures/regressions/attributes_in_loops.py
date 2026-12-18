# Attributes of objects read and set in loops long enough to be compiled, and everything that can
# change what they are in between.
class Point:
    scale = 2

    def __init__(self, x, y):
        self.x = x
        self.y = y


class Checked:
    def __init__(self):
        self._x = 0
        self.sets = 0

    @property
    def x(self):
        return self._x * 2

    @x.setter
    def x(self, value):
        self.sets += 1
        self._x = value


class Noisy:
    def __init__(self):
        self.a = 1

    def __getattr__(self, name):
        return 7 if name == "ghost" else None


class Body:
    def __init__(self, n):
        self.pos = Point(0.0, float(n))
        self.vel = Point(1.5, -0.25)
        self.mass = n
        self.count = 0
        self.log = []

    def step(self, dt, n):
        for i in range(n):
            self.pos.x += self.vel.x * dt
            self.pos.y = self.pos.y + self.vel.y * dt
            self.count += 1
            if i % 7 == 0:
                self.vel.x = -self.vel.x
            self.last = i, self.count
        return self.pos.x, self.pos.y, self.count, self.last


def counting(o, n):
    total = 0
    for i in range(n):
        o.x = i
        total += o.x * o.y
        o.y += 1
    return total, o.x, o.y


def going_over(points):
    total = 0
    for p in points:
        total += p.x * p.y
        p.x = total % 5
    return total, [p.x for p in points][:9]


def changing_types(n):
    p = Point(1, 2)
    seen = []
    for i in range(n):
        if i == n // 2:
            p.x = 0.5
        if i == n // 2 + 50:
            p.x = "text"
        if i == n // 2 + 100:
            p.x = 10**30
        if i == n // 2 + 150:
            p.x = True
        if i == n // 2 + 200:
            p = Point(i, -i)
        p.y = p.x
        seen.append(p.y)
        seen.append((p.x, i))
    return seen[::41], len(seen)


def missing(n):
    p = Point(1, 2)
    errors = []
    for i in range(n):
        try:
            if i == 900:
                del p.x
            if i == 950:
                p = Point(i, i)
            p.y = p.x + i
        except AttributeError as error:
            errors.append(str(error))
    return errors[:2], errors[-12:], len(errors), p.y


def overflowing(n):
    p = Point(2**62, 1)
    for i in range(n):
        p.y += 1
        if i > 1000:
            p.x += 2**55
    return p.x, p.y


def aliased(n):
    p = Point(0, 0)
    q = p
    for i in range(n):
        p.x += 1
        q.x += 2
        p.y = q.x
    return p.x, p.y


def containers(n):
    class Box:
        pass

    b = Box()
    b.key, b.name, b.items, b.other = 3, "name", [1, 2], Point(4, 5)
    seen, counts, kept = set(), {}, []
    for i in range(n):
        b.key = i % 11
        seen.add(b.key)
        seen.add((b.name, b.key))
        counts[b.name] = b.other.x
        counts[b.key] = b.items
        kept.append(b.other)
        b.other = b.other
        b.items = b.other
    return len(seen), len(counts), len(kept), kept[0] is kept[-1], b.items is b.other, sorted(map(str, seen))[:3]


def nested(points, n):
    total = 0.0
    for i in range(n):
        for p in points:
            for q in points:
                total += (p.x - q.y) / 2
        points[0].x = i
    return total


print(Body(3).step(0.5, 5000))
print(counting(Point(0, 1), 3000))
c = Checked()
c.y = 1
print(counting(c, 2500), c.sets)
print(going_over([Point(i, i + 1) for i in range(3000)]))
print(going_over([Point(i, 1.5 if i % 100 == 99 else i) for i in range(3000)]))
print(changing_types(2000))
print(missing(1200))
print(overflowing(4000))
print(aliased(3000))
print(containers(3000))
print(nested([Point(i, i * 0.5) for i in range(6)], 300))

noisy = Noisy()
ghosts = 0
for i in range(2500):
    ghosts += noisy.ghost + noisy.a
    noisy.a = ghosts % 3
print(ghosts, noisy.a)

shared = Point(1, 2)


def globals_too(n):
    total = 0
    for i in range(n):
        total += shared.x * i + shared.scale
        shared.y = total
    return total, shared.y


print(globals_too(3000))


def through_itself(n):
    p = Point(1, 2)
    p.at = p
    p.at.x = "once"
    for i in range(n):
        p.at.x = i
        p.at.y += p.at.at.x
        p.at.new = p.at
        p.at.at.at = p
    return p.x, p.y, p.new is p


print(through_itself(2500))

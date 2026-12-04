class Animal:
    kind = "animal"
    count = 0

    def __init__(self, name, sound="..."):
        self.name = name
        self.sound = sound
        Animal.count += 1

    def speak(self):
        return f"{self.name} says {self.sound}"

    def __repr__(self):
        return f"Animal({self.name!r})"

    @property
    def upper(self):
        return self.name.upper()

    @staticmethod
    def helper(x):
        return x * 2

    @classmethod
    def make(cls, name):
        return cls(name, "hi")


class Dog(Animal):
    kind = "dog"

    def __init__(self, name):
        super().__init__(name, "woof")
        self.tricks = []

    def speak(self):
        base = super().speak()
        return base + "!"

    def add(self, t):
        self.tricks.append(t)
        return self


d = Dog("rex")
print(d.speak(), d.kind, Animal.kind, d.upper, Dog.helper(4))
d.add("sit").add("roll")
print(d.tricks, [d, Animal("cat")], Animal.count)
print(isinstance(d, Animal), isinstance(d, Dog), issubclass(Dog, Animal), type(d).__name__, type(d) is Dog)
a = Animal.make("pup")
print(type(a).__name__, a.speak())
print(str(d), repr(d), f"{d}")
print(hasattr(d, "tricks"), hasattr(d, "nope"), getattr(d, "nope", 42))
setattr(d, "tricks", 3)
print(d.tricks)
try:
    d.missing
except AttributeError as e:
    print("AE", e)


class Vec:
    def __init__(self, x, y):
        self.x, self.y = x, y
    def __add__(self, o):
        return Vec(self.x + o.x, self.y + o.y)
    def __mul__(self, k):
        return Vec(self.x * k, self.y * k)
    def __rmul__(self, k):
        return self * k
    def __eq__(self, o):
        return isinstance(o, Vec) and (self.x, self.y) == (o.x, o.y)
    def __lt__(self, o):
        return (self.x, self.y) < (o.x, o.y)
    def __len__(self):
        return 2
    def __iter__(self):
        return iter((self.x, self.y))
    def __getitem__(self, i):
        return (self.x, self.y)[i]
    def __repr__(self):
        return f"Vec({self.x}, {self.y})"
    def __contains__(self, v):
        return v in (self.x, self.y)
    def __bool__(self):
        return bool(self.x or self.y)


v = Vec(1, 2) + Vec(3, 4)
print(v, v * 2, 3 * v, v == Vec(4, 6), v != Vec(4, 6), len(v), list(v), v[1], 6 in v, bool(Vec(0, 0)))
print(sorted([Vec(3, 1), Vec(1, 2), Vec(2, 0)]), max(Vec(1, 1), Vec(2, 0)))
print(Vec(1, 2) in [Vec(0, 0), Vec(1, 2)], [Vec(1, 2)] == [Vec(1, 2)])
x, y = Vec(7, 8)
print(x, y)


class Counter:
    def __init__(self, n):
        self.n = n
        self.i = 0
    def __iter__(self):
        return self
    def __next__(self):
        if self.i >= self.n:
            raise StopIteration
        self.i += 1
        return self.i


print(list(Counter(4)), sum(Counter(10)))


class Ctx:
    def __init__(self, name):
        self.name = name
    def __enter__(self):
        print("enter", self.name)
        return self
    def __exit__(self, et, ev, tb):
        print("exit", self.name, et.__name__ if et else None, ev)
        return et is ValueError


with Ctx("a") as c:
    print("body", c.name)
with Ctx("b"):
    raise ValueError("boom")
print("after")

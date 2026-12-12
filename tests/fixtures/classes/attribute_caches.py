# Reuse each lookup site as its receiver, layout and class hierarchy change.
class Base:
    def label(self):
        return "base"

class Child(Base):
    pass

def read(obj):
    try:
        return obj.value
    except AttributeError:
        return "missing"

def write(obj, value):
    obj.value = value

def call(obj):
    return obj.label()

a, b = Child(), Child()
print(read(a), read(a), call(a))
Base.value = 10
print(read(a))
Base.value = 11
print(read(a))
write(a, 1)
b.other = 20
write(b, 2)
a.other = 30
for obj in (a, b, a, b):
    write(obj, read(obj) + 1)
    print(read(obj), obj.other)

def replacement(self):
    return self.other

Base.label = replacement
print(call(a), call(b))
Child.label = lambda self: "child"
print(call(a), call(b))
a.label = lambda: "instance"
print(call(a), call(b))

# A data descriptor must win even over a field cached before it existed.
def store(obj, value):
    obj.other = value * 2

Base.value = property(lambda obj: obj.other, store)
print(read(a), read(b))
write(a, 50)
setattr(b, "value", 60)
print(read(a), getattr(b, "value"))
Child.value = 99
print(read(a), read(b), read(Child()))
write(a, 7)
print(read(a), a.other)
Base.value = 12
print(read(Base()), read(Child()), read(Base()))

# Cross the scan/index boundary with names built at runtime in opposite orders.
def fields(obj):
    obj.field17 += obj.field0
    print(obj.field0, obj.field15, obj.field16, obj.field17, obj.field23)

x, y = Child(), Child()
for i in range(24):
    setattr(x, "field" + str(i), i)
    setattr(y, "field" + str(23 - i), 100 + i)
    setattr(Base, "key" + str(i), 200 + i)
for obj in (x, y, x, y):
    fields(obj)
    print(getattr(obj, "field" + str(17)), obj.key0, obj.key23)
    Base.key23 += 1

# Resolve a callable property before evaluating an argument that replaces it.
class Handler:
    @property
    def run(self):
        return lambda n: n + 1

def replace():
    Handler.run = lambda self, n: n + 2
    return 10

handler = Handler()
for _ in range(2):
    print(handler.run(replace()))

# The same ordering applies when an instance field shadows the method.
handler.run = lambda n: n + 3

def replace_field():
    handler.run = lambda n: n + 4
    return 10

for _ in range(2):
    print(handler.run(replace_field()))

# If lookup fails, argument effects must not run.
def unexpected():
    print("argument ran")

try:
    handler.missing(unexpected())
except AttributeError:
    print("missing method")

# Argument effects on a plain method must be visible on the next call only.
def patch():
    Child.label = lambda self, value: "patched"
    return "original"

Child.label = lambda self, value: value
for _ in range(2):
    print(b.label(patch()))

# Reuse each site through small, spilled and indexed layouts. "score" moves
# between every possible position, including the promotion boundary.
class Record:
    pass

def update(record):
    record.score += 1
    return record.score

for width in (1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 18, 24, 32, 48):
    total = 0
    for position in range(width):
        row = Record()
        for i in range(width):
            if i == position:
                row.score = i
                total += update(row)
            else:
                setattr(row, "item" + str(i), i)
        total += update(row)
        setattr(row, "sco" + "re", position + 10)
        total += update(row)
        for i in range(width):
            if i != position:
                total += getattr(row, "item" + str(i))
    print(width, total)

# dataclass removes a field descriptor in the middle of an indexed class.
# A cached read from a later slot must follow the shift.
from dataclasses import dataclass, field

class Pending:
    head = "first"
    items: list = field(default_factory=list)
    tail = "last"

def ends(obj):
    return obj.head, obj.tail, obj.key23

for i in range(24):
    setattr(Pending, "key" + str(i), i)
print(ends(Pending()))
dataclass(Pending)
print(ends(Pending()), Pending().items)

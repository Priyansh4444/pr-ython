import json
class A:
    def who(self): return "A"
    def hello(self): return "A.hello"
class B(A):
    def who(self): return "B>" + super().who()
class C(A):
    def who(self): return "C>" + super().who()
class D(B, C):
    def who(self): return "D>" + super().who()
print(D().who(), [k.__name__ for k in (D, B, C, A)])

def make_class(tag):
    class Local:
        def __init__(self):
            self.tag = tag
        def get(self):
            return [self.tag + str(i) for i in range(2)]
    return Local
L = make_class("t")
print(L().get(), L().tag)

class Node:
    def __init__(self, val, children=None):
        self.val = val
        self.children = children or []
    def total(self):
        return self.val + sum(c.total() for c in self.children)
    def to_dict(self):
        return {"val": self.val, "children": [c.to_dict() for c in self.children]}
tree = Node(1, [Node(2, [Node(4)]), Node(3)])
print(tree.total(), json.dumps(tree.to_dict()))

class Registry:
    items = []
    @classmethod
    def add(cls, x):
        cls.items.append(x)
        return len(cls.items)
print(Registry.add(1), Registry.add(2), Registry.items, Registry().items)

class P:
    __slots_like = 1
    def __init__(self, n): self.n = n
    def __hash__like(self): pass
ps = {P(1), P(2)}
print(len(ps))
d = {}
p1 = P(1)
d[p1] = "x"
print(d[p1], p1 in d)

class E(Exception): pass
for i in range(3):
    try:
        if i == 1:
            raise E(i, "two")
        print("ok", i)
    except E as e:
        print("E", e.args, str(e))


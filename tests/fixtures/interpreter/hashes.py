# Numbers, None and tuples, ranges and frozen sets of them hash alike in every process; text and
# objects do not, but as consistently with themselves.
numbers = [0, 1, -1, -2, 2**31, -2**61, 2**61 - 1, 2**61, 2**62, 2**63 - 1, -2**63, 2**64, -(10**30), 7**100, True,
           0.0, -0.0, 0.5, -1.0, 1e300, 5e-324, 1 / 3, 1e16, float("inf"), float("-inf"), None]
print([hash(n) for n in numbers])
print([hash(t) for t in [(), (1,), (-1,), (1, 2), (2, 1), (1.5, (2, None)), ((), ()), tuple(range(50)), tuple(numbers)]])
print([hash(r) for r in [range(0), range(5, 2), range(3, 4), range(10), range(0, 9, 3), range(-5, 100, 7)]])
print([hash(frozenset(s)) for s in [(), (1,), (1, 2, 3), (0.5, -1), range(100), ((1, 2), None)]])
print(hash(2**64) == hash(float(2**64)), hash(1) == hash(1.0) == hash(True))
for a, b in [("abc", b"abc"), ("", b""), ("é", b"\xe9"), ("日本", "日" + "本"), (("a", 1), ("a", 1)), (range(2), range(0, 2, 1))]:
    print(hash(a) == hash(b), isinstance(hash(a), int))
print(hash(""), hash("a") != hash("b"), hash(("x",)) == hash(("x",)), hash(frozenset("ab")) == hash(frozenset("ba")))
for value in [[], {}, {1}, (1, [2]), ((1, {}),)]:
    try: print(hash(value))
    except TypeError as e: print(e)
class Node:
    def __init__(self): self.next = None
class Alike:
    def __eq__(self, other): return True
a, b = Node(), Node()
a.next, b.next = b, a
print(hash(a) == hash(a), hash(a) == hash(b), id(a) == id(b), id(a.next) == id(b), id(Node) == id(Node))
try: hash(Alike())
except TypeError as e: print(e)
seen, node = {}, a
while id(node) not in seen:
    seen[id(node)] = len(seen)
    node = node.next
print(sorted(seen.values()), seen[id(a)], id(a) % 16)
x = [1]; y = x; z = [1]
print(id(x) == id(y), id(x) == id(z), id(x) != id(seen), type(id(x)).__name__)

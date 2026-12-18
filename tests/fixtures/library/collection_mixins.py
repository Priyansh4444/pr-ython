"""Classes derived from those of `collections.abc`, which give them most of their methods."""
from collections.abc import (Collection, ItemsView, Iterable, KeysView, Mapping, MutableMapping, MutableSequence,
                             MutableSet, Reversible, Sequence, Set, Sized, ValuesView)

from collections import Counter

def tell(f, *a, **k):
    try:
        print(f(*a, **k))
    except Exception as e:
        print(type(e).__name__, e)

class M(Mapping):
    def __init__(self, *pairs): self.pairs = list(pairs)
    def __getitem__(self, key):
        for k, v in self.pairs:
            if k == key: return v
        raise KeyError(key)
    def __iter__(self): return (k for k, _ in self.pairs)
    def __len__(self): return len(self.pairs)
    def __repr__(self): return f"M({self.pairs})"

m = M(("a", 1), ("b", [2]))
print(m["a"], m.get("a"), m.get("z"), m.get("z", 5), "a" in m, "z" in m, list(m), len(m), bool(m))
print(m.keys(), m.items(), m.values())
print(list(m.keys()), list(m.items()), list(m.values()), len(m.items()), "a" in m.keys(), ("a", 1) in m.items(), [2] in m.values())
print(m == {"a": 1, "b": [2]}, {"a": 1, "b": [2]} == m, m != {}, m == 5, m == M(("b", [2]), ("a", 1)))
print(dict(m), {**m, "c": 3}, dict(m.items()), dict(m, d=1), sorted(m.items(), key=str))
def kw(**k): return k
print(kw(**m))
d = {"x": 0}; d.update(m); print(d)
print(sorted(m.keys() | {"q"}), m.keys() & {"a"}, sorted(m.keys() - {"a"}), {"a", "z"} & m.keys(), sorted(m.keys() ^ {"a", "c"}))
print(m.keys() == {"a", "b"}, m.keys() <= {"a", "b", "c"}, {"a"} < m.keys(), m.keys().isdisjoint({"z"}), m.keys() > {"a"})
tell(lambda: m["nope"]); tell(reversed, m); tell(hash, m); tell(lambda: m.pop("a"))
def bad(): m["a"] = 1
tell(bad)
def bad():
    del m["a"]
tell(bad)
print(isinstance(m, Mapping), isinstance(m, Collection), isinstance(m, Sized), isinstance(m, Reversible), isinstance(m, MutableMapping), issubclass(M, Mapping), isinstance(m.keys(), KeysView), isinstance(m.keys(), Set), isinstance(m.items(), ItemsView), isinstance(m.values(), ValuesView))
print(M.__name__, Mapping, KeysView.__name__)
class Partial(Mapping):
    def __len__(self): return 0
tell(Partial); tell(Mapping); tell(MutableMapping); tell(Sequence)

class Lower(MutableMapping):
    """Keys without case."""
    def __init__(self, data=(), **kw):
        self._d = {}
        self.update(data, **kw)
    def __getitem__(self, k): return self._d[k.lower()][1]
    def __setitem__(self, k, v): self._d[k.lower()] = (k, v)
    def __delitem__(self, k): del self._d[k.lower()]
    def __iter__(self): return (k for k, _ in self._d.values())
    def __len__(self): return len(self._d)
    def __repr__(self): return f"{type(self).__name__}({dict(self.items())})"
h = Lower({"Content-Type": "x"}, Accept="y")
h["ACCEPT"] = "z"; print(h, h["content-type"], "accept" in h, len(h))
del h["accept"]; print(h, list(h))
print(h.pop("content-type"), h.pop("nope", None), h); tell(h.pop, "nope"); tell(h.popitem)
print(h.setdefault("K", 1), h.setdefault("k", 2), h); h.update([("a", 1)], b=2); h.update(Lower({"q": 1})); print(h)
print(h.popitem(), h); h.clear(); print(h, len(h), bool(h)); tell(h.update, 5); tell(h.update, [(1, 2, 3)])
class Stack(MutableSequence):
    def __init__(self, *items): self.items = list(items)
    def __getitem__(self, i): return self.items[i]
    def __setitem__(self, i, v): self.items[i] = v
    def __delitem__(self, i): del self.items[i]
    def __len__(self): return len(self.items)
    def insert(self, i, v): self.items.insert(i, v)
s = Stack(3, 1, 2)
s.append(5); s.extend([7, 8]); s += [9]; print(s.items, s.pop(), s.pop(0), s.items, s.index(2), s.count(5), 7 in s, 70 in s)
s.reverse(); print(list(s), list(reversed(s)), s[-1], sorted(s), sum(s), max(s)); s.remove(7); tell(s.remove, 7); tell(s.index, 100)
s.extend(s); print(s.items); t = s; t += (1,); print(t is s, s.items); s.clear(); tell(s.pop); print(s.items, bool(s), isinstance(s, Sequence))
a, b = Stack(1, 2); print(a, b, *Stack(3, 4)); print(Stack(1) == Stack(1), Stack() != Stack())
del (u := Stack(1, 2))[0]; print(u.items)
class R(Sequence):
    def __init__(self, n): self.n = n
    def __len__(self): return self.n
    def __getitem__(self, i):
        if not 0 <= i < self.n: raise IndexError(i)
        return i * i
r = R(4); print(list(r), list(reversed(r)), r.index(9), r.index(4, 1, 3), r.count(1), 16 in r, [x for x in r], dict(enumerate(r)), list(zip(r, r)))
tell(r.index, 4, 3); tell(r.index, 4, -1)

class Bag(MutableSet):
    def __init__(self, items=()): self.d = list(dict.fromkeys(items))
    def __contains__(self, x): return x in self.d
    def __iter__(self): return iter(self.d)
    def __len__(self): return len(self.d)
    def add(self, x):
        if x not in self.d: self.d.append(x)
    def discard(self, x):
        if x in self.d: self.d.remove(x)
    def __repr__(self): return f"Bag({self.d})"
x, y = Bag([1, 2, 3]), Bag([3, 4])
print(x | y, x & y, x - y, x ^ y, x | [9], {9} | x, [3] & x, [1, 5] - x, {5} ^ x)
print(x == {1, 2, 3}, {1, 2, 3} == x, x <= Bag(range(9)), x < x, x >= y, x > Bag([1]), x.isdisjoint([7]), x != y, {1} < x)
z = x; z |= {7}; z &= {1, 2, 7}; z -= [2]; z ^= {1, 8}; print(z, z is x); z -= z; print(x); tell(z.pop); tell(z.remove, 1)
z.add(1); print(z.pop(), z); z |= [1, 2]; z.remove(1); z.clear(); print(z); tell(hash, z); tell(lambda: x < 5); tell(lambda: x | 5)
class Frozen(Set):
    def __init__(self, it=()): self.s = frozenset(it)
    def __contains__(self, x): return x in self.s
    def __iter__(self): return iter(sorted(self.s))
    def __len__(self): return len(self.s)
    def __or__(self, other): return super().__or__(other)
f = Frozen([2, 1]); print(list(f | Frozen([3])), list(f & [1]), f == {1, 2}, f._hash() == hash(frozenset([1, 2])), sorted(f))

class Typed(Mapping[str, "int"], Sized):
    def __getitem__(self, key): return len(key)
    def __iter__(self): return iter(("a", "bb"))
    def __len__(self): return 2
typed = Typed()
print(list(typed.items()), "x" in typed, {"a": 1, "bb": 2}.items() == typed.items())
class Loud(Lower):
    def pop(self, key, *default):
        print("pop", key)
        return super().pop(key, *default)
loud = Loud(a=1)
print(loud.pop("A"), loud.pop("A", 2), loud)
class Custom:
    def keys(self): return ["p", "q"]
    def __getitem__(self, key): return key * 2
print(dict(Custom()), {**Custom()}, kw(**Custom()), Counter(Custom().keys()))
class Own:
    def __delitem__(self, key): print("del", key)
    def __reversed__(self): return iter("ba")
    def __iadd__(self, other): print("iadd", other); return self
    def __isub__(self, other): return NotImplemented
    def __sub__(self, other): return "sub"
own = Own()
del own["x"], own[1, 2]
print(list(reversed(own)))
own += 1
own -= 1
print(own)
print([[hasattr(value, name) for name in ("keys", "append", "__len__", "real")] for value in ([], (), {}, 1, "a", set())])
def churn():
    lower = Lower()
    for i in range(3000):
        lower[f"k{i % 7}"] = i
        if i % 3 == 0: lower.pop(f"K{i % 7}", None)
        lower.setdefault(f"s{i % 5}", i)
    return len(lower), sum(lower.values()), sum(1 for k, v in lower.items() if v % 2)
print(churn())

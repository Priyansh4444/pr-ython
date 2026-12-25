data = [(i * 7919 % 101, i) for i in range(60)]
print(sorted(data)[:10], sorted(data, key=lambda t: t[1] % 5)[:12], sorted(data, key=lambda t: (-t[0], t[1]))[:5])
words = "the Quick brown fox Jumps over The lazy dog".split()
print(sorted(words), sorted(words, key=len), sorted(words, key=lambda w: w.lower()), sorted(words, key=len, reverse=True))
print(sorted([1, 2.5, 0, True, -1]), sorted([[2], [1, 5], [1]]), sorted([(1, "b"), (1, "a")], reverse=True))
class W:
    def __init__(self, n): self.n = n
    def __lt__(self, o): return self.n % 4 < o.n % 4
    def __repr__(self): return str(self.n)
print(sorted([W(i) for i in range(12)]))
try: sorted([1, "a"])
except TypeError as e: print(e)
l = [5, 3, 1]; print(l.sort(), l, l.sort(key=lambda x: -x), l)
s = ["b", "a"]; s.sort(); print(s, sorted({"z": 1, "a": 2}.items()), sorted({"z": 1, "a": 2}.items(), key=lambda kv: kv[1], reverse=True))

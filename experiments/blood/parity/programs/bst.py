class Node:
    __slots__ = ("key", "left", "right")
    def __init__(self, key): self.key, self.left, self.right = key, None, None
class Tree:
    def __init__(self): self.root = None; self.size = 0
    def add(self, k):
        if self.root is None: self.root = Node(k); self.size += 1; return
        n = self.root
        while True:
            if k == n.key: return
            side = "left" if k < n.key else "right"
            nxt = getattr(n, side)
            if nxt is None: setattr(n, side, Node(k)); self.size += 1; return
            n = nxt
    def walk(self, n, out):
        if n is not None: self.walk(n.left, out); out.append(n.key); self.walk(n.right, out)
        return out
    def depth(self, n): return 0 if n is None else 1 + max(self.depth(n.left), self.depth(n.right))
t = Tree()
x = 7
for _ in range(200): x = (x * 1103515245 + 12345) % 1000; t.add(x)
print(t.size, t.walk(t.root, [])[:10], t.depth(t.root))

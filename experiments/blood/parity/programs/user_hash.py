class P:
    def __init__(self, x): self.x = x
    def __eq__(self, o): return self.x == o.x
    def __hash__(self): return hash(self.x)
print({P(1): "a"}[P(1)], len({P(1), P(1), P(2)}), hash(P(5)))

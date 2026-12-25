class N:
    def __init__(self, v, nx): self.v = v; self.nx = nx
keep = []
for r in range(60):
    head = None
    for i in range(2000): head = N((i, str(i)), head)
    keep.append(head.v)
    d = {j: [j, {j: "v" + str(j)}] for j in range(500)}
    keep.append(len(d))
n, h = 0, head
while h: n += h.v[0]; h = h.nx
print(n, keep[-4:], d[499], sum(k for k in keep if isinstance(k, int)))
big = [[str(i) * 5 for i in range(200)] for _ in range(300)]
print(len(big), big[299][199], sum(len(x) for r in big for x in r))

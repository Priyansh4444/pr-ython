def build(n):
    g = {}
    for i in range(n):
        g[i] = [(i * 7 + 1) % n, (i * 13 + 5) % n, (i + 1) % n]
    return g
def bfs(g, start):
    dist = {start: 0}
    queue = [start]
    at = 0
    while at < len(queue):
        u = queue[at]
        at += 1
        d = dist[u] + 1
        for v in g[u]:
            if v not in dist:
                dist[v] = d
                queue.append(v)
    return dist
g = build(60000)
total = 0
for s in range(0, 5):
    d = bfs(g, s * 37)
    total += sum(d.values()) + max(d.values())
memo = {}
def collatz(n):
    steps = 0
    path = []
    while n != 1 and n not in memo:
        path.append(n)
        n = n // 2 if n % 2 == 0 else 3 * n + 1
    base = memo[n] if n != 1 else 0
    while path:
        base += 1
        memo[path.pop()] = base
    return base
print(total, max((collatz(i), i) for i in range(1, 60000)))

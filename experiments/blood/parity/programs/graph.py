g = {"a": {"b": 7, "c": 3}, "b": {"d": 2}, "c": {"b": 1, "d": 8}, "d": {}}
def dijkstra(s):
    dist, todo, prev = {s: 0}, set(g), {}
    while todo:
        u = min((n for n in sorted(todo) if n in dist), key=lambda n: dist[n], default=None)
        if u is None: break
        todo.remove(u)
        for v, w in g[u].items():
            if dist[u] + w < dist.get(v, float("inf")): dist[v] = dist[u] + w; prev[v] = u
    return dist, prev
d, p = dijkstra("a"); print(d, p)
def bfs(s):
    seen, q, order = {s}, [s], []
    while q:
        n = q.pop(0); order.append(n)
        for m in g[n]:
            if m not in seen: seen.add(m); q.append(m)
    return order
print(bfs("a"))

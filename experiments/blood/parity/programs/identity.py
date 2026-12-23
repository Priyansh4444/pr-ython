a = None; b = [1]; c = b; d = [1]
print(a is None, b is c, b is d, b is not d, a == None, True is True, type(b) is list)
x = {"a": b}; x["a"].append(2); print(b, c, d, x)
def mod(l): l.append(9); l = [0]; return l
print(mod(b), b)
row = [0] * 2; grid = [row] * 2; grid[0][0] = 1; print(grid)
t = ([1], 2); t[0].append(3); print(t)
e = [1, 2, 3]
for v in e:
    if v == 2: e.append(4)
print(e, [*e, *e][-1])
u = b; u += [7]; print(b is u, b); u = u + [8]; print(b is u, len(b))

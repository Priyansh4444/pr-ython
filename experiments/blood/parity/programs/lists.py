a = [3, 1, 2]
a.append(5); a.extend([7, 6]); a.insert(1, 9); a.insert(-1, 8); a.insert(100, 0)
print(a, len(a), a.index(9), a.count(1), 5 in a, 55 in a)
print(a.pop(), a.pop(0), a.pop(-2), a)
a.remove(9); a.sort(); print(a)
a.sort(reverse=True); print(a); a.reverse(); print(a)
b = a.copy(); b.clear(); print(a, b)
print([1, 2] + [3], [0] * 3, [1, 2] == [1, 2], [1, 2] < [1, 3], [1] < [1, 0], [[1], [2]] == [[1], [2]])
print(sorted("banana"), sorted([3, 1, 2], reverse=True), sorted(["b", "A", "c"], key=str.lower) if True else 0)
m = [[0] * 3 for _ in range(2)]
m[0][1] = 5
print(m)
y = [1, 2, 3]; y += (4, 5); y *= 2; print(y)
a, *b, c = [1, 2, 3, 4]; print(a, b, c)
(p, q), r = (1, 2), 3; print(p, q, r)
print([1, 2, 3].index(3, 1), list("abc"), list(range(3)), list({"a": 1}))
print(any([]), all([]), any([0, 1]), all([1, 0]))

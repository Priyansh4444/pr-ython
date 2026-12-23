def matmul(a, b, n):
    out = []
    for i in range(n):
        row = []
        ai = a[i]
        for j in range(n):
            s = 0.0
            for k in range(n):
                s += ai[k] * b[k][j]
            row.append(s)
        out.append(row)
    return out
n = 200
a = [[(i * j % 7) + 0.5 for j in range(n)] for i in range(n)]
b = [[(i + j) % 5 - 1.25 for j in range(n)] for i in range(n)]
c = matmul(a, b, n)
print(sum(sum(r) for r in c), c[3][4], c[n - 1][n - 1])

def place(row, n, cols, diag1, diag2):
    if row == n:
        return 1
    count = 0
    for c in range(n):
        if cols[c] or diag1[row + c] or diag2[row - c + n]:
            continue
        cols[c] = diag1[row + c] = diag2[row - c + n] = True
        count += place(row + 1, n, cols, diag1, diag2)
        cols[c] = diag1[row + c] = diag2[row - c + n] = False
    return count
print([place(0, n, [False] * n, [False] * (2 * n), [False] * (2 * n + 1)) for n in range(4, 12)])

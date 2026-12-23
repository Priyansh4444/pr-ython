def solve(n):
    out = []
    def place(row, cols, d1, d2, acc):
        if row == n: out.append(acc[:]); return
        for c in range(n):
            if c in cols or row + c in d1 or row - c in d2: continue
            acc.append(c)
            place(row + 1, cols | {c}, d1 | {row + c}, d2 | {row - c}, acc)
            acc.pop()
    place(0, set(), set(), set(), [])
    return out
print(len(solve(6)), solve(6)[0], len(solve(5)))
for r in solve(4): print("\n".join("." * c + "Q" + "." * (3 - c) for c in r), end="\n\n")

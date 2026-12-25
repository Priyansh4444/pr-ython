def roman(n):
    out = ""
    for v, s in [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")]:
        while n >= v: out += s; n -= v
    return out
def back(s):
    m = dict(I=1, V=5, X=10, L=50, C=100, D=500, M=1000); t = 0
    for a, b in zip(s, s[1:] + " "): t += -m[a] if m.get(b, 0) > m[a] else m[a]
    return t
print(all(back(roman(i)) == i for i in range(1, 4000)), roman(1994), roman(3999), back("MCMXCIV"))

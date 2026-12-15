# Precedence, associativity and operator spelling.
print(2 + 3 * 4 - 5 // 2 % 3, 2**3**2, -(2**2), (-2) ** 2, -2**2, 2**-1)
print(1 | 2 ^ 3 & 4 << 1 + 1, 1 | 6 & 3, 1 ^ 1 | 1, 16 >> 2 >> 1, 1 << 2 << 3)
print(10 - 4 - 3, 100 / 10 / 5, 7 // 2 * 2, 7 % 4 * 2, ~1 + 1, ~-1, - -3, +-+2, not 1 == 2)
x0 = 1
print(1 < 2 < 3, 1 < 3 < 2, 1 == 1 != 2, 3 in [3] == True, (3 in [3]) == True, x0 is not None)
print(not True or True and not False, 1 if 0 else 2 if 0 else 3, 1 and 0 or 5, 0 or None)
print(1 + 2 < 4 and 3 | 4 == 7, (3 | 4) == 7, 5 & 3 == 1, 5 not in [1] and 5 in [5])
print((lambda a, *b, c=3, **d: (a, b, c, d))(1, 2, x=4), [*range(3), *"ab"], {**{"a": 1}, "b": 2})
x = 5
x += 2; x -= 1; x *= 3; x //= 2; x **= 2; x %= 50; x <<= 2; x >>= 1; x |= 1; x ^= 3; x &= 0xFF
print(x)
x /= 4
print(x, x!=3, x<3, x>=3, x<=3, x==3)
if (n := 10) > 5: print(n)
a = [1, 2, 3, 4, 5]
print(a[1:3], a[::-1], a[-2:], a[:-2:2], a[...and 1])
print(f"{1+1=}" f"{'x':>3}|" "plain", 'a' "b" '''c''' """d""", r"\n" == "\\n", "\x41é\101\
end")
print("esc\\aped 'single' \"double\" tab\t|", 'it''s', "", '', """multi
line "quoted" text""", '\'', "\"")
def f(a:int=1, /, b:"str"="x", *, c:float=.5)->None: return (a, b, c)
print(f(), f(2, b=3, c=1e3), 0x_ff, 0b1_0, 0o17, 1_000, 1e-3, 1.5E+2, .5, 5., 1 if 1 else 2)
isnt, notable, inner, order, android, iffy, lambdas, Nonesuch, asx = range(9)
print(isnt, notable, inner, order, android, iffy, lambdas, Nonesuch, asx)
print([i for i in range(10) if i % 2 if i > 3], {i: j for i, j in zip("ab", (1, 2))}, {i for i in (1, 1)})
print(*[1, 2], sep="-", end="!\n")
t = 1,
u = 1, 2
(v), = [3]
print(t, u, v, (), (1,), ((1)), [], {}, {1}, (yes := 1, 2))
class C:
    def __floordiv__(self, o): return "floordiv"
c = C(); print(c // c, 2 * 3 // c if 0 else "skip")
assert 1, "fine"
print(u[0]if t else u[1], x if x else-1, [1,2][0]+3, {"a":1}["a"]-1, "a" "b"[0], not-1)

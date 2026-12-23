for i in range(3):
    for j in range(3):
        if j == 2: break
        if i == 1: continue
        print(i, j)
    else: print("never")
else: print("done")
n = 10
while n > 0:
    n -= 3
    if n == 4: continue
    print(n)
else: print("end", n)
x = 5
print("big" if x > 3 else "small", x if x else 0, not x, x and 7, 0 or "alt", None and 1, [] or {} or "z")
if x < 3: print("a")
elif x == 5: print("b")
else: print("c")
for i in range(10, 0, -3): print(i, end=",")
print()
for a, (b, c) in [(1, (2, 3)), (4, (5, 6))]: print(a, b, c)
if (n := 7) > 5: print(n)
print([y := 3, y ** 2], y)
assert x == 5, "no"
pass
del x
try: x
except NameError as e: print(e)

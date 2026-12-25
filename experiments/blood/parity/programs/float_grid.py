x = 1.0
for i in range(-30, 31, 3):
    v = 1.2345678912345 * 10.0 ** i
    print(i, v, -v / 3, round(v, 4))
for a in (3.7, -3.7, 0.0, 1e-9, 123.456):
    for b in (1.1, -1.1, 7.0, 0.3):
        print(a // b, a % b, a / b, a - b, a * b)

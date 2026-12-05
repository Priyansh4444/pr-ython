def mandel(cr, ci):
    zr = 0.0
    zi = 0.0
    n = 0
    while n < 200 and zr * zr + zi * zi < 4.0:
        zr, zi = zr * zr - zi * zi + cr, 2.0 * zr * zi + ci
        n += 1
    return n
total = 0
for y in range(60):
    for x in range(60):
        total += mandel(-2.0 + x * 0.0075, -1.5 + y * 0.0075)
print(total)

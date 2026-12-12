import json

small = (1 << 63) - 1
wide = 9223372036854775808
huge = 10**90
print(small + 1, -wide, -(-wide), abs(-wide), -wide // -1)
print(isinstance(wide, int), type(wide), int(wide), bool(huge - huge))
print(wide == 0x8000_0000_0000_0000, int(str(-huge)), int(hex(huge), 16))
print(bin(-wide), oct(wide), hex(-wide))
print(sum([small, 1, 1, -huge, huge]), round(huge, 3))
print(json.loads(json.dumps([wide, -wide, huge, -huge])))
for a in (wide, -wide - 1, huge, -huge):
    print(a << 3, a >> 4, a >> 500, ~a, a & small, a ^ -wide, a | 3)
    for b in (7, -17, huge, -huge):
        print(a + b, a - b, a * b, a / b, divmod(a, b))
    try:
        print(a % 0)
    except ZeroDivisionError as e:
        print(str(e))

# Avoid double rounding near the limit of a double's significand.
for n in (2**53 + 1, small, wide, wide + 1, 2**100, 2**100 + 1):
    f = float(n)
    print(n, f, int(f), n == f, n < f, n > f, n / 7, {n: 1}.get(f))
print((1 << 2000) / (1 << 2001), 0 / -huge, int(1e300))
try:
    float(2**1024)
except OverflowError as e:
    print(str(e))

# A compiled scalar function can promote after it has already warmed up.
def delta(x, y):
    return x - y

def convert(x):
    return int(x) + 1

for i in range(100):
    delta(i, 1)
    convert(i * 1.0)
print(delta(small, -1), convert(1e300), delta(4, 2))

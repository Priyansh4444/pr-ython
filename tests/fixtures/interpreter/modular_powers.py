# pow() with three arguments, of integers of any size, and hex() of bytes.
def attempt(*args):
    try:
        print(pow(*args))
    except (TypeError, ValueError) as error:
        print(type(error).__name__, error)


big = 10**30 + 57
for modulus in (1, -1, 2, 7, -7, 97, 2**61 - 1, -(2**63), big, -big, 3 * 2**70):
    for base in (0, 1, -1, 5, -12, 2**63 - 1, 2**64 + 3, -big):
        for exponent in (0, 1, 2, 65537, 2**100 + 1, -1, -3):
            attempt(base, exponent, modulus)
attempt(2, 3, 0)
attempt(big, -1, 0)
attempt(True, 2**70, 5)
data = bytes(range(256))
for size in (0, 1, 7, 15, 16, 17, 33, 256):
    print(data[:size].hex(), data[-size:].hex())

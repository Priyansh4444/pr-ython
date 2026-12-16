# struct and the conversions between int and bytes, with their errors.
import random
import struct


def attempt(function, *args, **kwargs):
    try:
        return repr(function(*args, **kwargs))
    except (struct.error, OverflowError, ValueError, TypeError) as e:
        return f"{type(e).__name__}: {e}"


rng = random.Random(5)
edges = [0, 1, -1, 127, 128, -128, -129, 255, 256, 2**31, -(2**31), 2**32, 2**63 - 1, 2**63, -(2**63), 2**64 - 1, 2**64]
floats = [0.0, -0.0, 1.5, 5.96e-08, 6.103515625e-05, 65504.0, 65519.99, 65520.0, 3.4028235677973366e38, 1e300, float("inf"), float("nan")]


def value(code):
    if rng.random() < 0.04:
        return rng.choice([None, "a", 1.5, b"ab", 2, []])
    if code in "efd":
        return rng.choice([rng.choice(floats), rng.uniform(-9, 9), rng.choice(edges)])
    if code in "csp":
        return bytes(rng.randrange(256) for _ in range(1 if code == "c" else rng.randrange(7)))
    return rng.choice([rng.choice(edges), rng.randrange(-100, 100), rng.randrange(128), True])


for _ in range(1500):
    format = rng.choice(["", "@", "=", "<", ">", "!"])
    values = []
    for _ in range(rng.randrange(5)):
        code = rng.choice("xcbBhHiIlLqQefd?spnNPk ")
        count = rng.choice([None, None, 0, 1, 2, 5])
        format += ("" if count is None else str(count)) + code
        if code in "sp":
            values.append(value(code))
        elif code not in "xk ":
            values += [value(code) for _ in range(1 if count is None else count)]
    if rng.random() < 0.05:
        values = values[1:]
    print(format, attempt(struct.pack, format, *values), attempt(struct.calcsize, format))

for _ in range(1500):
    format = rng.choice("@=<>!") + "".join(rng.choice(["x", "b", "B", "h", "H", "i", "I", "q", "Q", "?", "3s", "4p", "2h", "0i"]) for _ in range(rng.randrange(4)))
    data = bytes(rng.choice([0, 127, 128, 255, rng.randrange(256)]) for _ in range(struct.calcsize(format) + rng.choice([0, 0, 0, 1, -1])) )
    print(attempt(struct.unpack, format, data), attempt(struct.unpack_from, format, b"abcdefgh" + data, rng.randrange(-12, 12)))
    print(attempt(lambda: list(struct.iter_unpack(format, data * 2))))

print(struct.unpack("<3d2fe", struct.pack("<3d2fe", 0.1, -0.0, float("inf"), 0.5, 1e-45, 1 / 3)))
print(attempt(struct.unpack_from, "<h", buffer=b"abcd", offset=1), attempt(struct.pack, "5"), attempt(struct.unpack, "i", 3))
print(struct.error, issubclass(struct.error, Exception))

for _ in range(1500):
    number = rng.choice([rng.choice(edges), rng.randrange(-(2**40), 2**40) * 2**40 + rng.randrange(2**40), rng.randrange(-300, 300)])
    length, order, signed = rng.choice([-1, 0, 1, 2, 4, 8, 9, 12]), rng.choice(["big", "little", "none"]), rng.random() < 0.5
    print(attempt(number.to_bytes, length, order, signed=signed))
    data = bytes(rng.randrange(256) for _ in range(rng.randrange(12)))
    print(attempt(int.from_bytes, data, order, signed=signed), int.from_bytes(list(data)))
print((5).to_bytes(), True.to_bytes(2), (258).to_bytes(length=2, byteorder="little"), attempt(int.from_bytes, "ab"))

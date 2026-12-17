"""bytearray: building, changing, searching and handing it to functions that take bytes."""

import base64
import copy
import hashlib
import json
import os
import random
import struct
import tempfile


def attempt(label, action):
    try:
        print(label, repr(action()))
    except Exception as error:
        print(label, type(error).__name__, error)


# Building.
for source in [b"ab", [1, 2, True], range(3), 4, bytearray(b"x"), (c for c in b"gen"), {7: 1}]:
    print(repr(bytearray(source)), end=" ")
print(bytearray(), bytearray("hé", "utf-8"), bytearray(source=b"k"))
for source in ["text", None, 1.5, [256], [-1], ["a"], [2**70], [1.5], -1]:
    attempt(source, lambda: bytearray(source))
attempt("encoding", lambda: bytearray(b"a", "utf-8"))

# Items and slices.
data = bytearray(b"hello world")
print(data[0], data[-1], data[2:5], data[::-1], data[20:], len(data), bool(data), bool(bytearray()))
data[0] = 72
data[-1] = True
data[1:3] = b"EEE"
data[8:] = [33, 33]
data[0:0] = (c for c in b">>")
print(data, list(data[:3]))
del data[0]
del data[-1]
del data[2:4]
print(data)
for index in [99, -99, "a", 1.5, 2**70]:
    attempt(index, lambda: data[index])
    if index in (99, -99, "a"):
        attempt(index, lambda: data.pop(index))


def assign(index, value):
    data[index] = value


for index, value in [(0, 256), (99, 256), (99, 1), (0, "a"), ("a", 256), (0, b"a"), (0, 1.5)]:
    attempt((index, value), lambda: assign(index, value))


def assign_slice(value):
    data[1:2] = value


for value in ["ab", 5, [300], ["a"]]:
    attempt(value, lambda: assign_slice(value))
print(data)

# Methods that change it.
data = bytearray(b"cab")
alias = data
data.append(100)
data.extend(b"ef")
data.extend([103, 104])
data.extend(data)
data += b"!"
data += bytearray(b"?")
data.insert(1, 49)
data.insert(-1, 50)
data.insert(99, 51)
data.insert(-99, 52)
print(data, data.pop(), data.pop(0), data.pop(-2), alias is data)
data.remove(ord("a"))
data.reverse()
print(data, data.copy() is data, data.copy() == data)
data *= 2
print(data, alias is data)
data.clear()
print(data, alias)
for action in [
    lambda: data.pop(),
    lambda: bytearray(b"a").pop(4),
    lambda: data.remove(1),
    lambda: data.remove(300),
    lambda: data.append("a"),
    lambda: data.append(256),
    lambda: data.extend("a"),
    lambda: data.extend(5),
    lambda: data.extend([1, 2, 300]),
    lambda: data.insert("a", 1),
]:
    attempt("error", action)
print(data)

# Operators.
data = bytearray(b"abc")
print(data + b"d", b"d" + data, data * 2, 2 * data, data == b"abc", b"abc" == data, data != "abc")
print(data < b"abd", b"abd" <= data, data >= bytearray(b"abc"), [data] == [b"abc"], data in [b"abc"])
print(98 in data, b"bc" in data, data in b"xabcx", bytearray(b"z") in data, b"" in data)
for action in [
    lambda: data + "a",
    lambda: data + [1],
    lambda: "a" + data,
    lambda: [1] + data,
    lambda: data * "a",
    lambda: "a" in data,
    lambda: 256 in data,
    lambda: hash(data),
]:
    attempt("error", action)


class Other:
    def __radd__(self, other):
        return ("radd", bytes(other))


held = data
data += Other()
print(data, held + Other())

# The methods of bytes.
data = bytearray(b"  key = value, b=2\r\n")
print(data.strip(), data.lstrip(), data.rstrip(b"\n"), data.split(), data.split(b","), data.splitlines())
print(data.find(b"="), data.rfind(61), data.count(b" "), data.index(b"key"), data.find(bytearray(b"zz")))
print(data.upper(), data.lower(), data.replace(b" ", b""), data.hex(), data.decode(), data.startswith(b"  "))
print(data.partition(b"="), data.rpartition(b"="), data.partition(b"#"), data.rpartition(b"#"))
print(data.removeprefix(b"  "), data.removesuffix(b"\r\n"), data.endswith((b"x", bytearray(b"\n"))))
print(bytearray(b", ").join([b"a", bytearray(b"b")]), b"-".join([bytearray(b"a"), b"b"]))
print(b"abc".find(bytearray(b"c")), b"a,b".split(bytearray(b",")), b"abab".replace(bytearray(b"a"), b""))
print(b" a \x0b b\x1c".split(), b"xyx".strip(b"x"), b"12".isdigit(), b"".isdigit(), bytearray(b"a1").isalnum())
print(bytes.fromhex("00 ff\n7F"), bytearray.fromhex("61626"[:4]), bytearray.fromhex(" 20 "))
for text in ["0", "0g", "00 1", "0 1", 5, None]:
    attempt(text, lambda: bytes.fromhex(text))
for action in [
    lambda: data.index(b"#"),
    lambda: data.split(b""),
    lambda: data.partition(b""),
    lambda: data.find("a"),
    lambda: data.startswith("a"),
    lambda: data.strip("a"),
    lambda: data.join(["a"]),
    lambda: data.decode(data),
]:
    attempt("error", action)

# Loops see the bytes as they change.
data = bytearray(b"ab")
for byte in data:
    if len(data) < 6:
        data.append(byte + 1)
print(data, list(reversed(data)), sorted(data), sum(data), max(data), min(data), set(data) == set(bytes(data)))
places = iter(data)
print(next(places), list(places), list(places))
data.append(1)
print(list(places), list(enumerate(data))[:2], list(zip(data, "ab")), [*data][:2])
for byte in reversed(data):
    data.pop()
    print(byte, end=" ")
print(data)


def feed(target):
    for part in (b"x", b"y"):
        target.append(45)
        yield from part


target = bytearray(b"+")
target.extend(feed(target))
print(target)

# Functions that take bytes.
data = bytearray(b"12")
print(bytes(data), int(data), float(data), int(data, 8), str(data), str(data, "ascii"), f"{data}", "%s|%r" % (data, data))
print(ord(bytearray(b"a")), int.from_bytes(data, "big"), [data], {"k": data}, tuple(data))
print(hashlib.sha256(data).hexdigest() == hashlib.sha256(b"12").hexdigest(), base64.b64encode(data), json.loads(data))
print(struct.unpack(">H", data), struct.pack("3s", data), struct.unpack_from("B", data, 1))
random.seed(data)
first = random.random()
random.seed(b"12")
print(first == random.random())
attempt("error", lambda: int(bytearray(b"x")))
attempt("error", lambda: int(bytearray(b"x" * 300)))
attempt("error", lambda: float(bytearray(b"x")))
attempt("error", lambda: json.dumps(data))
attempt("error", lambda: ord(data))
nested = [data, data]
shallow, deep = copy.copy(nested), copy.deepcopy(nested)
data.append(51)
print(shallow, deep, deep[0] is deep[1], copy.copy(data) is data)
print(isinstance(data, bytearray), isinstance(data, (bytes, str)), isinstance(b"", bytearray), type(data) is bytearray)
print(type(data), type(data).__name__, callable(data), id(data) == id(alias := data))

with tempfile.TemporaryDirectory() as folder:
    path = os.path.join(folder, "out.bin")
    with open(path, "wb") as file:
        print(file.write(data), file.write(bytearray([0, 255])))
    with open(path, "rb") as file:
        print(bytearray(file.read()))
    try:
        with open(path, "w") as file:
            file.write(data)
    except TypeError as error:
        print(error)

match data:
    case [*_]:
        print("sequence")
    case bytes():
        print("bytes")
    case bytearray(whole):
        print("bytearray", whole is data)


def primes(limit):
    sieve = bytearray([1]) * (limit + 1)
    sieve[0:2] = b"\0\0"
    for number in range(2, int(limit**0.5) + 1):
        if sieve[number]:
            for multiple in range(number * number, limit + 1, number):
                sieve[multiple] = 0
    return [number for number, prime in enumerate(sieve) if prime]


print(sum(primes(20000)), len(primes(20000)))


def checksum(rounds):
    state = bytearray(range(256))
    total = 0
    for step in range(rounds):
        low, high = step & 255, (step * 7) & 255
        state[low], state[high] = state[high], state[low]
        state[low] ^= high
        total = (total + state[high]) & 0xFFFF
    return total, hashlib.md5(state).hexdigest()


print(checksum(30000))

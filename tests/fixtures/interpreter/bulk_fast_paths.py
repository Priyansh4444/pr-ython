"""Edge cases for bulk/SIMD string, bytes, base64, hex, fsum, repeat, list and fromkeys fast paths."""

import base64
import math

# 1. str.count / bytes.count / find / rfind / membership
print("aaa".count("aa"), "ababa".count("a"), "abc".count(""), "abc".count("a", 1, 3), "éé".count("é"))
print(b"aaa".count(b"aa"), b"ababa".count(b"a"), b"ababa".count(97), b"abc".count(b""), b"ab".count(b"a", 1))
print(b"abc".find(b"b"), b"abcab".rfind(b"b"), b"abc".find(b"z"), b"abc".index(b"c"), b"abcab".rindex(b"a"))
print(b"" in b"abc", b"b" in b"abc", b"bc" in b"abc", b"bd" in b"abc", 98 in b"abc", True in b"\x00\x01")
print((b"a" * 500 + b"b") in (b"a" * 5000 + b"b"), (b"a" * 500 + b"c") in (b"a" * 5000 + b"b"))
for bad in [lambda: 256 in b"a", lambda: -1 in b"a"]:
    try:
        bad()
    except ValueError as err:
        print(type(err).__name__, err)

# 2. str.replace / bytes.replace / bytes.split
print("abc".replace("x", "y"), "abc".replace("x", "y", 1), "aaaa".replace("a", "xy", 0))
print("aaaa".replace("a", "xy", 2), "aaaa".replace("a", "xy", -1), "ab".replace("", "-"))
print("ab".replace("", "-", 2), "héllo héllo".replace("é", "e"), "a--b--c".replace("--", ":"))
print(b"a,b,c".replace(b",", b";;"), b"a,b,c".replace(b"z", b"x"), b"a,,b,,c".replace(b",,", b":"))
print(b"a,b,c".split(b","), b"a,,b,,c".split(b",,"), b"abc".split(b","))

# 3. str.translate
t1 = str.maketrans("aeiou", "12345", " ")
print("hello world".translate(t1), "héllo wörld".translate(t1))
t2 = {ord("a"): "alpha", ord("b"): None, ord("c"): ord("Ω"), ord("é"): "E"}
print("abcéx".translate(t2))

# 4. bytes.hex / base64
all_bytes = bytes(range(256))
print(b"".hex(), all_bytes[:16].hex(), all_bytes.hex() == base64.b16encode(all_bytes).decode().lower())
for raw in [b"", b"f", b"fo", b"foo", b"foob", b"fooba", b"foobar", all_bytes]:
    enc = base64.b64encode(raw)
    assert base64.b64decode(enc) == raw
    uenc = base64.urlsafe_b64encode(raw)
    assert base64.urlsafe_b64decode(uenc) == raw
spaced = b"\n".join(base64.b64encode(all_bytes)[i : i + 16] for i in range(0, len(base64.b64encode(all_bytes)), 16))
print(base64.b64decode(spaced) == all_bytes, len(base64.b64decode(b"Zm9v")))

# 5. math.fsum
print(math.fsum([]), math.fsum([0.1] * 10), math.fsum([1e100, 1.0, -1e100]))
print(math.fsum([1.0, 1e-16, 1e-16, -1.0]), math.fsum((1, 2, 3, True, False)))
print(math.fsum(x * 0.1 for x in range(10)))
print(math.fsum([1e-200, 1e200, -1e200]))

# 6. sequence repeat
z = [0] * 5
print(z, [1, 2] * 3, [None, ..., True, 1.5] * 2, (1, 2) * 3, [0] * 0, [] * 5)
shared = [[]] * 3
shared[0].append(7)
print(shared)

# 7. list(str) / list(bytes) / dict.fromkeys
print(list(""), list("abc"), list("aéb"), list(b"abc"))
print(dict.fromkeys([1, 2, 1, 3], 0), dict.fromkeys(("a", "b")), dict.fromkeys(range(3), 9))
print(sorted(dict.fromkeys({"x", "y"}, 1).items()), dict.fromkeys(frozenset([5]), 2))
print(dict.fromkeys({"k": 10}, 20), dict.fromkeys((i for i in range(3)), 7))

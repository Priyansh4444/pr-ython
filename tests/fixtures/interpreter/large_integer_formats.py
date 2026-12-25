# Formats of integers beyond 64 bits, exact ratios of floats, and searches from a position.
import operator
import re

n = 10**30
for f in ("{:d}", "{}", "{:,}", "{:x}", "{:#x}", "{:_}", "{:>40}", "{:+d}", "{:040d}", "{:b}", "{:o}", "{:X}", "{:e}", "{:.3f}", "{:g}"):
    for v in (n, -n, 2**63):
        print(f, f.format(v))
print("%d %i %x %X %o %5d|%-50d|" % (n, -n, n, -n, n, n, n), "%s" % n, "%#x" % n, "%+d" % n, "%.40d" % n)
print("%f %e %g" % (n, n, n))
try: "{:.3d}".format(n)
except ValueError as e: print(e)
for x in (0.0, -0.0, 1.0, 0.5, -0.1, 1e300, 5e-324, 2.2250738585072014e-308, 3.25, 123456789.125, 1e-10, 7, True, 1.7976931348623157e308):
    print(x, x.as_integer_ratio())
for x in (float("inf"), float("nan")):
    try: x.as_integer_ratio()
    except (ValueError, OverflowError) as e: print(type(e).__name__, e)
print(operator.index(5), operator.index(True), operator.index(2**70), [f.__name__ for f in (operator.add, len, re.sub)])
print(int.from_bytes(map(int, "10.0.0.1".split(".")), "big"), int.from_bytes(range(3)))

text = "one two  three\nfour"
word, start = re.compile(r"\w+"), re.compile(r"^\w+", re.M)
for position in (0, 1, 3, 4, 9, 14, 15, 19, 40, -3):
    found = [word.match(text, position), word.search(text, position), start.match(text, position), start.search(text, position)]
    print(position, [(m.group(), m.span(), m.pos, m.endpos) if m else None for m in found])
print(word.search(text, 2, 5), word.match(text, 4, 6), word.match(text, 6, 4), word.search(text, endpos=2), word.match(text, pos=4))
behind, pair, accents = re.compile(r"(?<=t)w"), re.compile(r"(\w)(\w)?"), re.compile("[\x00-\x1f\u00e9\\x41-\\x43]+")
print(behind.match(text, 5), behind.match(text, 4), pair.match(text, 2).groups(), pair.match("abc", 2).groups())
print(accents.match("xé\tABCD", 1), accents.findall("éa\x01B"), re.findall(r"\x41|\u00e9|[\u0061-\u0063]", "Aébz"))
tokens, position = [], 0
scanner = re.compile(r"(?P<number>\d+)|(?P<name>[a-z]\w*)|(?P<space>\s+)|(?P<other>.)")
source = "x1 = 42 + yé*7"
while position < len(source):
    match = scanner.match(source, position)
    tokens.append((match.lastgroup, match.group()))
    position = match.end()
print(tokens)
for pattern in (r"(a)(b)?", r"((a)(b))", r"((a)())", r"(a)|(b)|(c)", r"(?P<x>a(?P<y>b))[)(](?P<z>\))?", r"(?:a)(?P<n>b)"):
    for text in ("ab", "b", "ab()", "ab))"):
        match = re.search(pattern, text)
        print(pattern, text, match and (match.lastindex, match.lastgroup))

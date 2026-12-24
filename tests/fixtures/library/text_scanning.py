"""Hand-written scanners: searches between bounds, methods read once, patterns from a position."""

import math
import re
from fractions import Fraction
from html.parser import HTMLParser

ASCII = "<p>text <a href='x'>link</a></p>\n" * 12
WIDE = "<p>téxt² <a href='x'>lïnk</a>東京</p>\n" * 12


def attempt(action):
    try:
        return action()
    except (ValueError, TypeError) as error:
        return type(error).__name__


def bounds(text):
    size = len(text)
    for part in ["<", "</a>", "", "zz", "\n", "é"]:
        for start in [0, 1, 7, -5, size - 1, size, size + 3]:
            row = [text.find(part, start), text.rfind(part, start), text.count(part, start)]
            row += [text.startswith(part, start), text.endswith(part, start)]
            row.append(attempt(lambda: text.index(part, start)))
            row.append(attempt(lambda: text.rindex(part, start)))
            for end in [start + 4, start - 1, size + 9, -2]:
                row += [text.find(part, start, end), text.rfind(part, start, end), text.count(part, start, end)]
                row += [text.startswith(part, start, end), text.endswith(part, start, end)]
            print(repr(part), start, row)


def plain(text):
    for part in ["<", "text", "", "zz", "é"]:
        print(repr(part), text.find(part), text.rfind(part), text.count(part), text.startswith(part), text.endswith(part))
        print(attempt(lambda: text.index(part)), attempt(lambda: text.rindex(part)))
    none = None
    print(text.find("a", none), text.find("a", none, 9), text.count("a", True), text.startswith(("<", "t"), 3))
    print(attempt(lambda: text.find(3)), attempt(lambda: text.find("a", "b")))


for sample in [ASCII, WIDE]:
    bounds(sample)
    plain(sample)


def methods_read_at_one_place():
    for value in ["a-b-a", [1, 2, 1], "xyx", b"-a-", [], {1, 2}, (1, 1), {"count": 1}]:
        try:
            method = value.count
        except AttributeError as error:
            print("no", error)
            continue
        print(method("a") if isinstance(value, str) else method(b"-") if isinstance(value, bytes) else method(1))
    for value in ["Ab", "cD", b"Ef"]:
        lower = value.lower
        print(lower(), lower() == value.lower())


methods_read_at_one_place()

WORD = re.compile(r"\w+")
OPEN = re.compile("<([a-z]+)[^>]*>")
ANY = re.compile(".")
FOLDED = re.compile(r"[a-z]+", re.IGNORECASE)


def tokens(text, pattern):
    place, found = 0, []
    while place < len(text):
        match = pattern.match(text, place)
        if match:
            found.append((match.group(), match.start(), match.end(), match.pos, match.endpos))
            place = match.end()
        else:
            place += 1
    return len(found), found[:3], found[-2:]


for sample in [ASCII, WIDE, "é" + ASCII, "x\u0301²" * 200]:
    for pattern in [WORD, OPEN, ANY, FOLDED]:
        print(tokens(sample, pattern))
        print(pattern.search(sample, 90), pattern.search(sample, 90, 92), pattern.match(sample, 4, 5))


class Links(HTMLParser):
    def __init__(self):
        super().__init__()
        self.seen = []

    def handle_starttag(self, tag, attrs):
        self.seen.append((tag, dict(attrs), self.getpos()))

    def handle_data(self, data):
        self.seen.append(data)


for sample in [ASCII, WIDE, "a &amp; b<br/>&eacute;<!-- c --><i x=1 y>z"]:
    parser = Links()
    parser.feed(sample)
    parser.close()
    print(len(parser.seen), parser.seen[:4], parser.seen[-3:])

BIG = 2**80 * 3
print(math.gcd(BIG, 2**70 * 9), math.gcd(BIG, 12), math.gcd(-BIG), math.gcd(0, BIG), math.gcd(BIG, 7, 5), math.gcd())
print(math.lcm(BIG, 5), math.lcm(2**62, 3), math.lcm(BIG, 0), math.lcm(), math.lcm(0, 4), math.lcm(-(2**63)))
print(math.gcd(-(2**63), 0), math.gcd(-(2**63), 2**63 - 1), math.lcm(6, 4, 10), math.gcd(True, 4))
for wrong in [1.5, "2", None]:
    print(attempt(lambda: math.gcd(BIG, wrong)), attempt(lambda: math.lcm(4, wrong)))
print(sum((Fraction(1, i) for i in range(1, 120)), Fraction(0)).limit_denominator(1000))


class Finder:
    def find(self, part, start=0):
        return part, start

    count = index = find


print(Finder().find("a", 3), Finder().count("b"), Finder().index("c", 4))

# Patterns each matching engine takes: linear-time ones, and ones that need backtracking with
# and without a literal prefix to search for. Every function must agree on where they match.
import re

TEXTS = [
    "",
    "foo",
    "foo foo-bar barfoo x.foo(",
    "aab abab ba a\nb\n",
    "é foo日b x1 22 A_a",
    "def foo(self, x=1):\n    return foo(x)\n",
    "key: value; key2: 'v 2'\n" * 3,
]
PATTERNS = [
    r"\bfoo\b", r"foo\b", r"\Boo", r"^\w+", r"\w+$", r"(\w+)\s*\(([^)]*)\)", r"(?P<k>\w+): (?P<v>[^;\n]*)",
    r"a|ab|b", r"(a)|(b)", r"(?:a(b)?)+?b", r"[^\W\d_]+", r"\d{1,2}", r"x?", r"(x)?", r"\.",
    r"foo(?=\()", r"foo(?!\()", r"(?<=\s)foo", r"(?<!\w)foo(?!\w)", r"(\w)\1", r"(?P<c>\w)(?P=c)",
    r"a*+b", r"(?>a+)b", r"(?<=a|b)b", r"key(?=2)", r"key(?!2): (\w+)", r"\w+(?<!o)\b", r"(?<=(a))b",
]


def show(m):
    return m and (m.span(), m.groups(), m.groupdict(), m.group())


for pattern in PATTERNS:
    for flags in (0, re.I, re.M | re.S):
        if flags == re.I and (r"\1" in pattern or "(?P=" in pattern):
            continue
        compiled = re.compile(pattern, flags)
        for text in TEXTS:
            print(pattern, int(flags), show(compiled.search(text)), show(compiled.match(text)), show(compiled.fullmatch(text)))
            print([m.span() for m in compiled.finditer(text)] if "|" not in pattern else compiled.sub("<>", text.strip()))
            print(compiled.findall("foo aab key: v foo("), compiled.split("a foo: b; ab", maxsplit=1))

# A failed search with a word boundary once took quadratic time.
print(re.search(r"\bneedle\b\s+x", "some words without it " * 20000))
print(len(re.findall(r"(?<!\w)it\b", "some words without it " * 20000)))

# Exercise Unicode case folding, word boundaries and classes in both engines.
for pattern in (r"\bk\w+\s+\d+\b", r"(?<=:)k\w+\s+\d+(?=!)"):
    print(re.findall(pattern, ":Kλ\u3000٣٤!", re.I))

# Alternate ASCII and Unicode subjects on the same compiled pattern.
for pattern in (r"\w+", r"\W+", r"[^\W\d_]+", r"\b\w+\b", r"\B", r"\b\w\B\w\b"):
    compiled = re.compile(pattern)
    for text in ("a2", "²¼", "e\u0301_\u200d‿", "ok"):
        print(compiled.findall(text), compiled.split(text), compiled.sub(".", text))
        print(show(compiled.search(text)), show(compiled.match(text)), show(compiled.fullmatch(text)))

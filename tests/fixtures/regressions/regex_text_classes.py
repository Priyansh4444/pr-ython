"""Patterns are compiled for the kind of text they search, and must not differ between kinds."""
import re

PATTERNS = [
    r"\w+", r"\W+", r"\d+", r"\D+", r"\s+", r"\S+", r"\b\w", r"\Bb", r"[\w.-]+@[\w-]+", r"[^\W\d_]+",
    r"[\S\n]+", r"[^\s,]+", r"[-\w]+", r"[a-z0-9-]+", r"(?i)k+\w", r"(?P<a>\w+)\s(?P<b>\w+)$",
    r"(?=\w)\S", r"(?<!\d)\d\d?(?!\d)", r"^\s*#.*", r"(\w)\1",
]
TEXTS = [
    "", "plain ascii_text 42", "a\x1cb\x1dc", "café 東京 7", "x² ٣ ½", "é a b c",
    "aa  bb\n\n# note\n", "user-name@host-1.example", "K K ſ s", "1-2--3+,", "\n",
]
for source in PATTERNS:
    compiled = re.compile(source)
    for text in TEXTS:
        results = [compiled.findall(text), compiled.split(text), compiled.sub("<>", text)]
        for name in ("search", "match", "fullmatch"):
            found = getattr(compiled, name)(text)
            direct = getattr(re, name)(source, text)
            assert (found and found.span()) == (direct and direct.span())
            results.append(found and (found.span(), found.groups()))
        print(ascii(source), ascii(text), ascii(results))

# The pattern of a match searches anywhere, however the match was made.
print(re.match("a", "ab").re.search("ba").span(), re.fullmatch("a", "a").re.findall("aba"))
print(re.match(r"\w", "a").re.findall("a 東"), re.match(r"\w", "a").re is re.compile(r"\w"))
print(len({re.compile("x"), re.compile("x")}), {re.compile("x"): 1}[re.compile("x")])

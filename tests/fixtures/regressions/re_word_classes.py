"""Compare the normal and specialized matchers on the same compiled patterns."""
import re

characters = [
    "K", "k", "K", "ſ", "S", "λ", "Й", "é", "猫", "한", "Ж", "界", "𐐀",
    "۵", "６", "²", "٣", "💎", "!", "_", "\u3000", "\t", "\u2002", "\n",
    "\x1c", "\xa0", "\u2029", "\u2009", "7", " ", "\u0301", "\u200d", "‿", "Ⅹ", "¼",
]
patterns = [
    r"\d+", r"\s+", r"\D+", r"\S+", r"[k-s]", r"k", r"[A-Z]+", r"\b[kK]\b",
    r"(?<=:)\w+(?=!)", r"\w+", r"\W+", r"(\w)\1", r"[^\W\d_]+", r"\b\w+\b",
    r"\B\w+", r"\b", r"\B", r"\w\b", r"\b\S+\b", r"[\w.]+", r"[^\w]+", r"\b\w\B\w\b",
]
for pattern in patterns:
    for flags in (0, re.I):
        if flags and r"\1" in pattern:
            continue  # Case-insensitive backreferences run in CPython.
        compiled = re.compile(pattern, flags)
        for char in characters:
            print(compiled.findall(":" + char + char + "!"))

for text in ["a²_b", "\u200d", "ſK", "°¼.٣", "3_4", "‿", "_\u0301_", "αα㊿",
             r"foo\b²", "𐐀²日", "\u20dd", "🇫🇷¦", "one 22"]:
    for pattern in [
        r"\B", r"\b", r"\b\w+\b", r"(\w+)\W?", r"(?<=\w)\W", r"\B\W+\B",
        r"[.\w]+", r"[\W-]+", r"\w(?=\W)", r"\w+\b", r"(\b)(\w+)", r"\w\B",
        r"[\b\w]+", r"\\b\w+", r"[\W\w]+", r"(?P<word>\w+)\b", r"[\W\d]",
        r"\b_\b", r"(\B)(\W)", r"(?<!\w)\w+", r"\W\b\w",
    ]:
        compiled = re.compile(pattern)
        spans = [m.span() for m in compiled.finditer(text)]
        print(pattern, text, compiled.findall(text), spans, compiled.sub(":", text), compiled.split(text))

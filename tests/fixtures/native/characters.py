# Loops over strings and variables that hold one character, '' or None.


def kinds(src):
    n = [0] * 12
    prev = ""
    quote = None
    for i, ch in enumerate(src):
        if quote:
            if ch == quote and prev != "\\":
                quote = None
                n[0] += 1
        elif ch in "\"'":
            quote = ch
            n[1] += 1
        elif ch.isdigit():
            n[2] += int(ch)
        elif ch.isalpha() or ch == "_":
            n[3] += ord(ch.lower()) - ord("a")
        elif ch.isspace():
            n[4] += 1
        elif ch in ("+", "-", "*", "/", ""):
            n[5] += 1
        elif ch not in {"(", ")", "[", "]"}:
            n[6] += i
        elif "(" <= ch < "[":
            n[7] += 1
        else:
            n[8] += 1
        if prev == ch:
            n[9] += 1
        if prev is None:
            n[10] += 1
        if quote is not None:
            n[11] += 1
        prev = ch
    return n, prev, quote


source = """def f(x, y=[1, 2]): return "a\\"b" + 'c' * x // 33 - ((y))__ZZ\n""" * 80
print(kinds(source))
print(kinds(source + '"open'))


# A string that grows is the interpreter's.
def words(text):
    out = []
    cur = ""
    for ch in text:
        if ch.isalnum():
            cur += ch
        elif cur:
            out.append(cur)
            cur = ""
    if cur:
        out.append(cur)
    return len(out), out[:5], out[-1]


print(words("the quick, brown fox 42 jumps; over" * 100))


def caesar(text, k):
    return "".join(chr((ord(c) - 97 + k) % 26 + 97) if c.islower() else c for c in text)


print(caesar("hello, World! xyz" * 100, 3)[-60:])

VOWELS = "aeiou"
PAIRS = ("ab", "c", "", 3)


def lookups(text):
    local = "xyz" + text[:1]
    return (
        sum(1 for c in text if c in VOWELS),
        sum(c in local for c in text),
        sum(c in PAIRS for c in text),
        sum(c not in "\x00\x7f !~azAZ" for c in text),
        any(c == "!" for c in text),
        all(c != "!" for c in text),
        min(c for c in text),
        max(c for c in text),
    )


print(lookups("the quick brown fox" * 200), lookups("".join(map(chr, range(128))) * 20))


def is_operator(c):
    return c in "+-*/"


def operators(text):
    total = 0
    for c in text:
        if is_operator(c):
            total += 1
    return total, is_operator(""), is_operator("+-"), is_operator("-*-")


print(operators("a+b*c-d/e" * 300))


def every_method(text):
    seen = [0] * 12
    for c in text:
        seen[0] += c.isdigit()
        seen[1] += c.isalpha()
        seen[2] += c.isalnum()
        seen[3] += c.isspace()
        seen[4] += c.isupper()
        seen[5] += c.islower()
        seen[6] += c.isidentifier()
        seen[7] += c.isprintable()
        seen[8] += c.istitle()
        seen[9] += c.isascii()
        seen[10] += ord(c.upper())
        seen[11] += ord(c.lower()) + ord(chr(ord(c)))
    return seen


print(every_method("".join(map(chr, range(128))) * 12))


def empties(times):
    c = ""
    hits = [0] * 9
    for i in range(times):
        hits[0] += c == ""
        hits[1] += not c
        hits[2] += c in "abc"
        hits[3] += c in ("a", "")
        hits[4] += c.isalpha() or c.isascii()
        hits[5] += c < "a"
        hits[6] += c.lower() == c.upper()
        hits[7] += c is None
        hits[8] += (c or "z") == "z"
        c = "ab"[i % 2] if i % 3 else ""
    return hits, c


print(empties(1500))


def maybe(times):
    last = None
    found = [0] * 6
    for i in range(times):
        found[0] += last is None
        found[1] += last is not None
        found[2] += last == "a"
        found[3] += last != "a"
        found[4] += last in ("a", "b")
        found[5] += 1 if last else 0
        last = None if i % 3 == 0 else "ab"[i % 2]
    return found, last


print(maybe(1500), maybe(1501))

# Comprehensions make strings.
print(["".join([c for c in "abc1d2" * 300 if c.isdigit()])[:4], sorted({c.upper() for c in "abcab" * 500})])
print(sorted({c: ord(c) for c in "abcab" * 500}.items()), [(c, i) for i, c in enumerate("xyz" * 400)][-2:])
print([c if c != "b" else None for c in "abc" * 400][:4], [c or "-" for c in "ab" * 500][:2])


# Leaving a loop with and without a value.
def find(text, what):
    for i, c in enumerate(text):
        if c == what:
            return c if i % 2 else i
        if c == "?":
            return
        if c == "!":
            return None
    return "nothing"


print([find("a" * n + "b?", "b") for n in (2000, 2001)], find("a" * 2000, "b"), find("a" * 2000 + "?", "b"))
print(find("a" * 2000 + "!", "b"))

# Text that is not ASCII, or stops being.
mixed = "naïve café " * 200
print(sum(1 for c in mixed if c == "é"), sum(c.isspace() for c in mixed), find(mixed * 3, "q"))


def shifted(text, by):
    total = 0
    for c in text:
        d = chr(ord(c) + by)
        total += d == "é" or d == "b"
    return total


print(shifted("a" * 1200, 1), shifted("a" * 1200 + "y" * 3, 112))


# Errors come with their lines.
def digits(text):
    total = 0
    for c in text:
        total += int(c)
    return total


for text in ("12" * 700, "12" * 700 + "x", "12" * 700 + " "):
    try:
        print(digits(text))
    except ValueError as e:
        print(e)


def codes(times):
    total = 0
    c = "a"
    for i in range(times):
        total += ord(c)
        if i == 1400:
            c = ""
    return total


try:
    print(codes(1200), codes(1500))
except TypeError as e:
    print(e)

# Module variables that the loop and what it calls both change.
state = ""
log = []


def note(c):
    global state
    log.append(c)
    state = "long" if len(log) == 30 else c


for c in "ab(c)d;" * 400:
    if state == "(":
        state = ""
    if c == ";":
        note(c)
    elif c == "(":
        state = c
print(state, len(log), c)

# Nested loops over strings, and a string bound to another one meanwhile.
lines = ["if (a) { b; }", "", "}", "x = '{';"] * 100
depth = total = 0
for line in lines:
    for at, c in enumerate(line):
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
        total += at
print(depth, total)

row = "abc" * 5
count = 0
for i in range(300):
    for c in row:
        if c == "c":
            count += 1
            if i % 100 == 99:
                row = row + "c"
print(count, len(row))


def pairs(a, b):
    same = 0
    for x, y in zip(a, b):
        if x == y:
            same += 1
        elif x > y:
            same -= 1
    return same


print(pairs("kitten" * 300, "sitting" * 300), pairs("a" * 1100, "b" * 2000))

spaces = 0
i = 0
text = "  indented\ttext\n" * 120
while i < len(text):
    c = text[i]
    if c == " " or c == "\t":
        spaces += 1
    i += 1
print(spaces, repr(c))

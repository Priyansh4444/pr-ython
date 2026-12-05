# Patterns that start with literal text, quantified or not, followed by lookarounds, classes and
# groups: searching must find the same matches whether or not it skips ahead to the literal.
import re

state = 2024


def pick(n):
    global state
    state = (state * 1103515245 + 12345) % 2**31
    return (state >> 8) % n


heads = ["a", "ab", "abc", r"\.a", r"\.ab", "b-", r"a\-", "ca", r"\.", "x", "aa", r"\(a", "a b", "a:"]
tails = ["", "?", "*", "+", "{2}", "{0}", "{1,2}"]
rests = ["", r"(?![\w-])", r"(?=b)", r"(?!a)", r"\b", "[bc]", r"\d", "(b)", "(a|b)", "c?", ".", r"\w+", "$", "(?=c)d?"]
alphabet = "aabbc.- (:1x\n"
for case in range(1500):
    head = heads[pick(len(heads))]
    tail = tails[pick(len(tails))]
    rest = rests[pick(len(rests))]
    pattern = head + tail + rest
    text = "".join(alphabet[pick(len(alphabet))] for _ in range(pick(60)))
    if pick(4) == 0:
        text = text * 20
    spans = [m.span() for m in re.finditer(pattern, text)]
    found = re.search(pattern, text)
    print(
        repr(pattern),
        len(spans),
        spans[:4],
        found and found.span(),
        found and found.groups(),
        re.findall(pattern, text)[:3],
        re.subn(pattern, "<>", text)[1],
        len(re.split(pattern, text)),
    )
    it = re.finditer(pattern, text)
    first = next(it, None)
    print(first and first.group(), [m.start() for m in it][:3])

events = []

def source(text):
    events.append("source")
    return text

def scan(text):
    kept = []
    line = "untouched"
    for line in source(text).splitlines():
        if line == "break":
            break
        if line == "return":
            return kept
        if not line:
            continue
        kept.append(line)
        text = "changed"
    else:
        kept.append("done")
    return kept, line

for text in ("", "a\r\n\nb\rc", "aa\nbb\ncc\n", "a\nbreak\nb", "return\nx", "\x85µ\u2028я\u2029Ω"):
    print(scan(text))

class Custom:
    def splitlines(self):
        events.append("custom")
        return [1, 2]

print(scan(Custom()), events)
try:
    for line in "a\nbad\nc".splitlines():
        if line == "bad":
            raise ValueError(line)
    else:
        print("unexpected")
except ValueError as error:
    print(str(error), line)

try:
    for a, b in "xy\nz".splitlines():
        print(a, b)
except ValueError:
    print("unpack")

for line in "x\r\ny".splitlines(True):
    print(repr(line))
lines = "x\ny".splitlines()
for line in lines:
    if line == "x":
        lines.append("z")
    print(line)

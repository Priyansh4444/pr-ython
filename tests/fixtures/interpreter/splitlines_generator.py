events = []

def source():
    events.append("read")
    return "WARN one\r\n\nok\u2028WARN two\rWARN three\n"

g = (1 for line in source().splitlines() if line.startswith("WARN"))
print(events)
print(next(g), sum(g), list(g))
print(sum(1 for line in source().splitlines() if line.startswith("WARN")), events)
for text in ("", "\n", "\r\n\r\n", "a\vb\fc\x1cd\x1de\x1ef\x85g\u2028h\u2029尾"):
    print(sum(3 for line in text.splitlines() if line.endswith("")))
    print(sum(-1 for line in text.splitlines() if "尾" in line))
    print(sum(2 for line in text.splitlines() if "a" not in line))
    print(list(line for line in text.splitlines()))
print(list(line for line in "a\r\nb\n".splitlines(True)))

class Custom:
    def splitlines(self):
        events.append("method")
        return "xy"

def custom():
    events.append("custom")
    return Custom()

g = (line for line in custom().splitlines())
print(events, list(g))
lines = "a\nb".splitlines()
g = (line for line in lines)
lines.append("c")
print(list(g))

def keep(line):
    events.append(line)
    return line != ""

g = (1 for line in "a\n\nb".splitlines() if keep(line))
print(events)
print(sum(g), events)
try:
    g = (line for line in None.splitlines())
except AttributeError:
    print("missing method raised at generator creation")

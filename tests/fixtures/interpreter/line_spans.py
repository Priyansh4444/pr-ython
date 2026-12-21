# Borrowed lines of str.splitlines(): the same results compiled and interpreted.

def tally(text):
    counts = {}
    total = 0
    headed = 0
    ended = 0
    marked = 0
    exact = 0
    for line in text.splitlines():
        counts[line] = counts.get(line, 0) + 1
        total += len(line)
        if line.startswith("a"):
            headed += 1
        if line.endswith("z"):
            ended += 1
        if "q" in line:
            marked += 1
        if line == "ab":
            exact += 1
        if not line:
            total += 1
    return counts, total, headed, ended, marked, exact, line if text else "empty"


def measure(text):
    total = 0
    headed = 0
    ended = 0
    marked = 0
    exact = 0
    for line in text.splitlines():
        total += len(line)
        if line.startswith("a"):
            headed += 1
        if line.endswith("z"):
            ended += 1
        if "q" in line:
            marked += 1
        if line == "ab":
            exact += 1
        if not line:
            total += 1
    return total, headed, ended, marked, exact, line if text else "empty"


parts = ["alpha", "beta", "alpha", "gamma", "qz", "ab", ""] * 400
text = "\n".join(parts)
counts, total, headed, ended, marked, exact, last = tally(text)
print(counts["alpha"], counts["beta"], counts["gamma"], counts[""], total, headed, ended, marked, exact, last)
print(measure(text))

n = 0
headed = 0
for line in ("a\r\nb\r\n" * 400).splitlines():
    n += len(line)
    if line.startswith("a"):
        headed += 1
print(n, headed, line)

n = 0
for line in "Straße\nΩ\n".splitlines():
    n += len(line)
print(n, line)

n = 0
for line in "a\n\x85b\nc".splitlines():
    n += len(line)
print(n, line)

kept = "keep"
for line in "".splitlines():
    kept = "gone"
print(kept)

for line in "a\nb".splitlines():
    pass
else:
    print("else", line)

seen = 0
for line in "a\nstop\nb".splitlines():
    if line == "stop":
        break
    seen += 1
else:
    seen = -1
print(seen, line)

# A body that needs the line as a value stays on the interpreter.
out = []
for line in "x\ny".splitlines():
    out.append(line)
print(out, line)


# A line captured by a closure stays in its cell.
def captured_after(text):
    for line in text.splitlines():
        if len(line) == 1:
            pass
    return lambda: line


def captured_before(text):
    seen = []
    get = lambda: line
    for line in text.splitlines():
        if len(line) == 4:
            seen.append(get())
    return seen, get()


print(captured_after("a\nb\nc\n" * 4000)())
print(captured_before(("a\n" * 4000) + "stop\nb\n"))


# A callout inside a module-level loop must see the current global line.
def peek_global():
    return line


for line in (("a\n" * 12000) + "stop\nb\n").splitlines():
    if len(line) == 4:
        print(peek_global())

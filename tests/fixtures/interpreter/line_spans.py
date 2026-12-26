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


# Assigning the borrowed line into a kept name or a sequence must see this iteration.
def assign_seed(text):
    last = "seed"
    n = 0
    for line in text.splitlines():
        last = line
        n = len(line)
    return last, n


def assign_list(text):
    last = []
    n = 0
    for line in text.splitlines():
        last = line
        n = len(line)
    return last, n


def assign_unicode(text):
    last = "éé"
    n = 0
    for line in text.splitlines():
        last = line
        n = len(line)
    return last, n


def assign_unbound(text):
    n = 0
    for line in text.splitlines():
        last = line
        n = len(line)
    return last, n


def augassign_line(text):
    last = "seed"
    n = 0
    for line in text.splitlines():
        last += line
        n = len(line)
    return last[-2:], n


plain = "\n".join(["aa"] * 20000 + ["zz"])
print(assign_seed(plain))
print(assign_list(plain))
print(assign_unicode(plain))
print(assign_unbound(plain))
print(augassign_line(plain))


# Leaving the loop through return, raise, assert or a native error must publish the line.
boom = "\n".join(["aa"] * 20000 + ["boom"])


def except_raise(text):
    try:
        for line in text.splitlines():
            n = len(line)
            if line == "boom":
                raise ValueError("x")
    except ValueError:
        return line, n


def except_div(text):
    try:
        for line in text.splitlines():
            n = len(line)
            if line == "boom":
                n = 1 // 0
    except ZeroDivisionError:
        return line, n


def finally_raise(text):
    seen = []
    n = 0
    try:
        try:
            for line in text.splitlines():
                n = len(line)
                if line == "boom":
                    raise ValueError("x")
        finally:
            seen.append(line)
    except ValueError:
        return seen, n


def finally_return(text):
    seen = []
    try:
        for line in text.splitlines():
            n = len(line)
            if line == "boom":
                return seen
    finally:
        seen.append(line)
    return seen


def finally_nested_return(text):
    seen = []
    try:
        for line in text.splitlines():
            n = len(line)
            if line == "boom":
                if n == 4:
                    return seen
    finally:
        seen.append(line)
    return seen


def except_continue_raise(text):
    try:
        for line in text.splitlines():
            n = len(line)
            if line == "aa":
                continue
            raise ValueError("x")
    except ValueError:
        return line, n


def except_assert(text):
    try:
        for line in text.splitlines():
            n = len(line)
            assert line == "aa"
    except AssertionError:
        return line, n


def except_assert_len(text):
    try:
        for line in text.splitlines():
            n = len(line)
            assert len(line) != 4
    except AssertionError:
        return line, n


def except_assert_msg(text):
    try:
        for line in text.splitlines():
            n = len(line)
            assert n != 4, line
    except AssertionError as error:
        return str(error), n


print(except_raise(boom))
print(except_div(boom))
print(finally_raise(boom))
print(finally_return(boom))
print(finally_nested_return(boom))
print(except_continue_raise(boom))
print(except_assert(boom))
print(except_assert_len(boom))
print(except_assert_msg(boom))


try:
    for line in boom.splitlines():
        n = len(line)
        if line == "boom":
            n = 1 // 0
except ZeroDivisionError:
    print("mod", line, n)


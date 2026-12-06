# difflib.unified_diff on generated line lists: repeated lines, empty inputs, the autojunk
# path (200+ lines), context sizes and header options.
import difflib

state = 99


def draw(n):
    global state
    state = (state * 1103515245 + 12345) % 2147483648
    return (state >> 8) % n


def lines(count, vocabulary):
    return [f"line {draw(vocabulary)}\n" for _ in range(count)]


def mutate(seq):
    out = list(seq)
    for _ in range(draw(6)):
        action = draw(3)
        at = draw(len(out) + 1)
        if action == 0:
            out.insert(at, f"new {draw(50)}\n")
        elif action == 1 and out:
            del out[min(at, len(out) - 1)]
        elif out:
            out[min(at, len(out) - 1)] = f"changed {draw(9)}\n"
    return out


for case in range(250):
    size = [0, 1, 3, 10, 40, 220, 400][draw(7)]
    a = lines(size, [2, 5, 30, 1000][draw(4)])
    b = mutate(a) if draw(4) else lines(draw(30), 5)
    n = [0, 1, 3, 5][draw(4)]
    diff = list(difflib.unified_diff(a, b, "a.txt", "b.txt", n=n))
    print(case, len(a), len(b), n, len(diff))
    print("".join(diff), end="")

old = ["one\n", "two\n", "three\n", "four\n"]
new = ["zero\n", "one\n", "tree\n", "four\n"]
for line in difflib.unified_diff(old, new, fromfile="Original", tofile="Current",
                                 fromfiledate="2005-01-26 23:30:50", tofiledate="2010-04-02 10:20:52", lineterm=""):
    print(line)
print(list(difflib.unified_diff(old, old)), list(difflib.unified_diff([], [])), list(difflib.unified_diff([], ["x"])))
print(list(difflib.unified_diff("abc".split(), "abd".split(), lineterm="")))
print("".join(difflib.unified_diff(("a\n", "b\n"), ("b\n",), n=0)))

# Subscripting a split must match CPython, including the fields a fast path returns
# without building the rest of the list. A variable limit stays on the ordinary call.


def show(label, fn):
    try:
        value = fn()
    except Exception as exc:
        print(label, type(exc).__name__, exc)
    else:
        print(label, repr(value))


texts = ["", " ", "a", "a b", "a  b", "  a", "a b c d e", "abc", "α β γ δ", "a::b::c::d", "::", "sepSEPend"]
limit = 3
for text in texts:
    show("all0", lambda text=text: text.split(" ")[0])
    show("all-1", lambda text=text: text.split(" ")[-1])
    show("sp0", lambda text=text: text.split(" ", 0)[0])
    show("sp3-2", lambda text=text: text.split(" ", 3)[2])
    show("sp3-3", lambda text=text: text.split(" ", 3)[3])
    show("sp3--1", lambda text=text: text.split(" ", 3)[-1])
    show("sp-1-2", lambda text=text: text.split(" ", -1)[2])
    show("var3-2", lambda text=text: text.split(" ", limit)[2])
    show("rs2-0", lambda text=text: text.rsplit(" ", 2)[0])
    show("rs1--1", lambda text=text: text.rsplit(" ", 1)[-1])
    show("rs0", lambda text=text: text.rsplit(" ", 0)[0])
    show("colon", lambda text=text: text.split("::", 1)[0])
    show("colon1", lambda text=text: text.rsplit("::", 1)[-1])
    show("kw", lambda text=text: text.split(sep=" ", maxsplit=3)[2])
    show("ws", lambda text=text: text.split()[0])

show("past", lambda: "a b".split(" ", 3)[2])
show("past-neg", lambda: "a".split(" ")[-2])
show("empty-sep", lambda: "ab".split("", 1)[0])
show("bool-limit", lambda: "a b c".split(" ", True)[0])
show("const", lambda: "a b c d e".split(" ", 3)[2])
show("multi", lambda: "aSEPbSEPcSEPd".split("SEP", 2)[2])
show("rmulti", lambda: "aSEPbSEPcSEPd".rsplit("SEP", 2)[0])
show("lead", lambda: " b c".split(" ", 2)[0])
show("trail", lambda: "a b ".split(" ", 2)[2])
show("only", lambda: "".split(" ")[0])

# The hot shape: one field of a log line, literal limit and index.
counts = {}
blob = "\n".join(f"2024-01-01T00:00:00Z INFO service/{i % 5} msg={i}" for i in range(30))
for line in blob.splitlines():
    key = line.split(" ", 3)[2]
    counts[key] = counts.get(key, 0) + 1
print(sorted(counts), sum(counts.values()))

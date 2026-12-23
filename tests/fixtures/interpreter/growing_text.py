"""`+=` on text in attributes, lists and dicts, which can grow in place, and what must not change."""


class Plain:
    label = "class "

    def __init__(self, text):
        self.text = text


class Checked:
    def __init__(self):
        self.held = "a"

    @property
    def text(self):
        return self.held

    @text.setter
    def text(self, value):
        self.held = value.upper()


item = Plain("start")
other = item.text
for step in range(5):
    item.text += str(step)
    item.label += f"<{step}>"
print(item.text, other, item.label, Plain.label)
checked = Checked()
checked.text += "bc"
print(checked.text, checked.held)
item.text += item.text
kept = item.text
item.text += "é"
print(item.text, kept)

table, names = {"a": "x", 1: "y", 2.0: "z"}, ["p", "q"]
alias = table["a"]
for key in ("a", 1, 2.0, True, "a"):
    table[key] += f"{key}!"
for at in (0, -1, 1, True):
    names[at] += "é" * (at + 2)
print(table, names, alias)
table["a"] += table["a"]
names[0] += names[1]
print(table["a"], names)
def missing_key():
    table["none"] += "x"


def missing_place():
    names[5] += "x"


def number():
    names[0] += 1


def nothing():
    table["a"] += None


for wrong in (missing_key, missing_place, number, nothing):
    try:
        wrong()
    except Exception as error:
        print(type(error).__name__, error)
print(table["a"], names[0], len(table))


def grow(count):
    box, table = Plain(""), {"k": ""}
    seen = []
    for step in range(count):
        box.text += "ab"
        table["k"] += "é" if step == count - 2 else "c"
        if step % 1000 == 0:
            seen.append(box.text)
    return len(box.text), len(table["k"]), [len(text) for text in seen], table["k"][-3:]


print(grow(5000))
print(sum(b"abc"), sum(bytearray(b"\xff" * 1000)), sum(b"", 5), sum(b"ab", 0.5), sum(b"a", 2**63 - 1))

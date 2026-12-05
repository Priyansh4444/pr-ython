# Parenthesized with-items (Python 3.10+), and parentheses that belong to the expression.
class Ctx:
    def __init__(self, name):
        self.name = name
    def __enter__(self):
        print("enter", self.name)
        return self.name.upper()
    def __exit__(self, *exc):
        print("exit", self.name, exc[0].__name__ if exc[0] else None)
        return False

with (Ctx("a") as a, Ctx("b") as b):
    print(a, b)
with (
    Ctx("c") as c,
    Ctx("d"),
):
    print(c)
with (Ctx("e")) as e:
    print(e)
with (Ctx("f")):
    print("f body")
with Ctx("g") as g, (Ctx("h")) as h:
    print(g, h)
try:
    with (Ctx("i") as i, Ctx("j") as j):
        raise ValueError(i + j)
except ValueError as err:
    print("caught", err)

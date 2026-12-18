"""A class body looks for a name in itself, then among the globals and builtins."""

x = 5
v = "global"


class Same:
    x = x
    size = len
    len = 3
    for step in range(2):
        x = x + step
    text = [v for _ in range(2)]


print(Same.x, Same.size("ab"), Same.len, Same.text)


def outer():
    z = 7

    class Hides:
        try:
            z = z
        except NameError as error:
            print(type(error).__name__, error)

    class Reads:
        w = z

    return Reads.w, hasattr(Hides, "z")


print(outer())


def parameter(v):
    class Takes:
        v = v

    return Takes.v


print(parameter(3))


class Unbinds:
    if 0:
        x = 1
    print(x)
    gone = 1
    del gone
    try:
        print(gone)
    except NameError as error:
        print(type(error).__name__, error)
    x = 10
    print(x)
    del x
    print(x)
    v = v.upper()
    v = v + "!"

    def method(self):
        return v


print(Unbinds.v, Unbinds().method())
try:

    class Missing:
        absent = absent

except NameError as error:
    print(type(error).__name__, error)

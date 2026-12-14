# Length counts code points. Non-ASCII case conversions can change the count.
measure = len
for text in (
    "", "a", " \t", " Hello World  ", "\x1cLeFT\x1f", "\u2002 A \u3000",
    "  Straße  ", "İ", "  ﬃ  ", "ᴬ\u0301🙂", "x" * 255, "é" * 128, "Z" * 1024,
):
    print(len(text), measure(text), len(text.strip()), len(text.rstrip()), len(text.lstrip()))
    print(len(text.lower()), len(text.upper()), len(text.strip().lower()), len(text.lstrip().upper()))
    print(len(text.strip(" A")), len(text.rstrip().strip()))
    if text.isascii():
        print(len(text.swapcase()), len(text.capitalize()), len(text.strip().casefold()), len(text.title()))


def local(text):
    return len(text), len(text.rstrip()), len(text.lstrip().upper())


print(local("  test "), local("  ß  "))
events = []


class Custom:
    def strip(self):
        events.append("strip")
        return "example"


def make():
    events.append("make")
    return Custom()


print(len(make().strip().lower()), events)
print(len([1, 2]), len(b"two"))
try:
    print(len(text.strip(42)))
except TypeError:
    print("bad argument")


def shadow(len, text):
    return len(text.strip().lower())


print(shadow(lambda value: value + "!", " A "))

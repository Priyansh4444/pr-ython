import tomllib
from pathlib import Path

DOCUMENT = r'''
# a comment
title = "TOML \"example\" \u00e9\x41"
path = 'C:\Users'
[owner]
name = """
Tom
Preston \
    Werner"""
born = 1979-05-27T07:32:00.5-08:00
day = 1979-05-27
zulu = 2024-02-29 01:02:03Z
[numbers]
all = [1_000, -17, 0xff, 0o17, 0b11, 6.02e23, -0.0, 1e3, inf, -inf, nan,]
point = { x = 1, y.z = [true, false], }
"quoted key"."and more" = "''two'' 'quotes'"
[[products]]
name = "Hammer"
[[products]]
[products.size]
w = 1
[[products.tags]]
t = []
'''
BROKEN = [
    "a = ",
    "a = 1\na = 2",
    "[a]\n[a]",
    "a = [1, 2\n",
    "a = {b = 1",
    "a = {b = 1, b = 2}",
    "a = [1]\n[a.b]",
    "a = 'x",
    'a = "\\q"',
    'a = "é\\ud800"',
    "a b = 1",
    "a = 1 b",
    "é = 1",
    "[[a]\n",
    "a = 2024-02-30",
    "a.b = 1\na = 2",
    "a = {b = {c = 1}, b.d = 2}",
    "# \x00",
    "\r",
]
print(tomllib.loads(DOCUMENT))
print(tomllib.loads(DOCUMENT.replace("\n", "\r\n")) == tomllib.loads(DOCUMENT), tomllib.loads(""))
Path("a.toml").write_text('[x]\ny = "日本"\n')
with open("a.toml", "rb") as file:
    print(tomllib.load(file, parse_float=float), file.read())
for text in BROKEN:
    try:
        print(tomllib.loads(text))
    except tomllib.TOMLDecodeError as error:
        print(repr(error), error.msg, error.pos, error.lineno, error.colno, error.doc == text, error.args)
for call in [lambda: tomllib.load(open("a.toml")), lambda: tomllib.loads(b"a = 1"), lambda: tomllib.loads(5)]:
    try:
        print(call())
    except (TypeError, ValueError) as error:
        print(type(error), error)

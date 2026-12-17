# Flags of re, snapshots of __dict__, del of attributes and names used as soft keywords.
import re
from types import SimpleNamespace

for flags in (re.A, re.ASCII | re.I, re.A | re.M | re.S, re.I | re.M | re.S, re.X, re.X | re.A):
    print(re.compile("a", flags), re.compile("a", flags).flags)
text = "aé b\x1cc\x85d٣3  x_\n"
for pattern in (r"\w+", r"\W+", r"\s", r"\S+", r"\d", r"\D+", r"\b", r"\B", r"\bx", r"[\w-]+", r"[^\s]+"):
    print(pattern, [m.span() for m in re.finditer(pattern, text, re.ASCII)], [m.span() for m in re.finditer(pattern, text)])
    print(re.findall(pattern, "a b\x1cc 1_", re.A), re.findall(pattern, "a b\x1cc 1_"))
print(re.sub(r"\s+", " ", "a \t b\x1c  c", flags=re.A), re.split(r"\W", "a-éb", flags=re.A), re.findall(r"b\z", "ab"))
text = "ab 12-34 #x [a b] a  b"
for pattern in (r"""
    (\d+)   # first
    -       # dash # more
    (\d+)""", r"a \ + b", r"[ #a]+ # set", r"a b", r"\# x", r"[] ]+", r"[^ ]+", r"a + b ?", r" (?: a | b )+ ", r"(?P<n> \w ) (?P=n)?", "", " # only"):
    compiled = re.compile(pattern, re.X)
    print(compiled, [m.span() for m in compiled.finditer(text)], compiled.findall(text))


class Plain:
    shared = 1

    def __init__(self, **kw):
        for key, value in kw.items():
            setattr(self, key, value)

    def __eq__(self, other):
        return self.__dict__ == other.__dict__


p = Plain(a=1, b=[2])
print(vars(p), p.__dict__["a"], "b" in vars(p), "shared" in p.__dict__, list(vars(p).items()), dict(vars(p), c=3), dict(**vars(p)))
print(p == Plain(a=1, b=[2]), p != Plain(a=2), sorted(vars(SimpleNamespace(y=1, x=2))), len(vars(Plain())))
del p.a
print(vars(p), hasattr(p, "a"))
p.a = 5
delattr(p, "b")
print(vars(p), getattr(p, "b", None))
try:
    del p.missing
except AttributeError as error:
    print(error)
for value in (3, "s", None, [1], (), {}, 2.5, print, int, Plain, ValueError, p, lambda: 0):
    print(hasattr(value, "__name__"), getattr(value, "__name__", "none"))

match = re.match("a+", "aab")
type = "kind"
lazy = [1]
print(match.group(), match is None, type, lazy)
match = [match, 1]
match[1] += 1
if match[1] == 2:
    print(type[0], lazy[0])
lazy import json
lazy from os import path as where
type Alias = list[int]
print(json.dumps([1]), where.basename("a/b"))

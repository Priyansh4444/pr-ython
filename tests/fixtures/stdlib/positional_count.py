# The re functions warn on stderr about a positional count or maxsplit, once per line.
import re


def first(text):
    return re.sub("a", "b", text, 1)


for text in ("aaa", "caa"):
    print(first(text), re.split("a", text, 1))
print(re.subn("A", "b", "aaa", 0, re.I), re.sub("a", "b", "aaa", 0, flags=re.I))
print(
    re.sub("a",
           "b", "aaa", 2),
)

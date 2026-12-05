# The matching functions take flags as their third positional argument without a warning.
import re

print(re.search("a", "xA", re.I), re.match("a", "A", re.IGNORECASE), re.fullmatch("a.b", "A\nB", re.I | re.S))
print(re.findall("^b", "a\nb\nB", re.M | re.I), [m.span() for m in re.finditer("x", "XxX", re.I)])
print(re.search("a", "A", 0), re.findall("a", "aA", flags=re.I))

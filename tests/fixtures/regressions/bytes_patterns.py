"""Regular expressions for bytes, and the escape for the character of number 0."""

import re

data = b"key: caf\xc3\xa9\x00\xff\xfe id=42; id=7\nKEY: \xe9t\xe9 \x01\x02\x7f end"
print(re.search(rb"id=(\d+)", data), re.findall(rb"id=(\d+)", data), re.findall(rb"[\x80-\xff]+", data))
print([(match.span(), match.group(), match.groups()) for match in re.finditer(rb"(?P<name>\w+): (\S+)", data)])
print(re.findall(rb"\w+", data), re.findall(b"key", data, re.I), re.split(rb"[\s\0]+", data))
print(re.sub(rb"\xff\xfe", b"", data), re.subn(rb"id=(\d+)", rb"<\1>", data), re.sub(rb"\d+", lambda match: match.group() * 2, data))
print(re.compile(rb"\xe9.\b", re.S | re.M), re.compile(b"a").flags, re.compile(b"a").pattern, re.compile(rb"^(?P<k>K)E", re.M).search(data).groupdict())
print(re.escape(b"a.b\xff c"), re.escape("a.b\xff c"), re.match(b"key", bytearray(data)), re.fullmatch(rb".*", data, re.S).end())
print(re.compile(b"[^\x00-\x7f]").search(data, 10), re.compile(rb"\xe9").search(data, 5, 9), len(re.findall(rb"\b", data)), len(re.findall(b"", data)))
print(re.findall("[\0-\x1f]|\\0", "a\0b\x01c\0"), re.findall(r"\012|[\011]", "a\n\tb"))
found = re.search(rb"(\d)(x)?", data)
print(found.groups(b"-"), found.lastindex, found.string == data, found.re.groups, found[1], found.start(2))
for pattern, subject in ((b"a", "a"), ("a", b"a"), ("a", 5), (b"a", None)):
    try:
        re.search(pattern, subject)
    except TypeError as problem:
        print(problem)

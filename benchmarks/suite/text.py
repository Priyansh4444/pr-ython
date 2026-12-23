# %% string_building
parts = []
for i in range(200_000):
    parts.append(f"{i:05d}:{i / 7:.2f}")
print(len(",".join(parts)))
# %% concatenate
text = ""
for i in range(200_000):
    text += "ab"
print(len(text))
# %% string_methods
total = 0
for i in range(80_000):
    line = f"  Key{i} = Value {i}  "
    key, _, value = line.strip().partition(" = ")
    total += len(key.lower().replace("key", "k")) + value.startswith("Value 1") + value.count("1")
print(total)
# %% characters
text = "Hello, World 123! " * 20_000
out = []
for ch in text:
    if ch.isalpha():
        out.append(ch.upper())
    elif ch.isdigit():
        out.append("#")
print(len("".join(out)))
# %% regex_findall
import re
text = open("log.txt").read()
print(len(re.findall(r"\b\d{3}\b", text)), len(re.findall(r"user=(\w+) .*?ms=(\d+)", text)))
# %% regex_sub_function
import re
text = open("log.txt").read()[:1_500_000]
print(len(re.sub(r"ms=(\d+)", lambda m: "s=" + str(int(m.group(1)) / 1000), text)))
# %% regex_match_lines
import re
pattern = re.compile(r"^(?P<date>\S+) (?P<level>[A-Z]+) user=(?P<user>\w+)")
levels = {}
for line in open("log.txt"):
    found = pattern.match(line)
    if found:
        levels[found["level"]] = levels.get(found["level"], 0) + 1
print(levels)
# %% regex_backtracking
import re
text = ("<a href='x'>one</a> <b>two</b> " * 3_000)
print(len(re.findall(r"<(\w+)[^>]*>(.*?)</\1>", text)), len(re.split(r"\s*(?:<|>)\s*", text)))
# %% unicode
text = "Grüße, Welt – 你好 🙂 " * 10_000
print(len(text), len(text.encode()), text.upper().count("SS"), text[5:9], sum(ord(c) > 127 for c in text))
# %% bytes_and_struct
import struct
data = b"".join(struct.pack("<IHB", i, i % 65_536, i % 256) for i in range(60_000))
print(sum(a + b + c for a, b, c in struct.iter_unpack("<IHB", data)), data[:20].hex(), data.count(b"\0"))
# %% textwrap_and_difflib
import difflib, textwrap
a = [f"line {i}" for i in range(2_000)]
b = [line for i, line in enumerate(a) if i % 50] + ["tail"]
print(len(list(difflib.unified_diff(a, b))), len(textwrap.fill("lorem ipsum dolor sit amet " * 2_000, 80)))
# %% split_and_join
text = open("log.txt").read()
print(sum(len(line.split()) for line in text.splitlines()), len(" ".join(text.split())))

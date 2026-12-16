"""What repr() escapes: characters that are unassigned, separators or invisible."""
shown = []
for code in list(range(0x100, 0x3100)) + list(range(0x9F00, 0xD800)) + list(range(0xE000, 0x11000)):
    if len(repr(chr(code))) == 3:
        shown.append(code)
print(len(shown), sum(shown), repr("͸߼֐\U0001f600​ꃰ 日本 é\xad"))

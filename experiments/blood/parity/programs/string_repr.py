print(repr("it's"), repr('say "hi"'), repr("both ' and \""), repr("tab\there"), repr("nl\n"), repr("back\\slash"))
print(repr("\x00\x1f\x7f"), repr("é"), repr("\u200b"), repr("😀"), repr("\xa0"), ascii("é€😀"))
print(["a", "b'c"], {"k": 'v"'}, ("x",))
print("\101\x41\u0041", r"\n raw", """tri
ple""")
print('a\
b')
print(repr(""), str(None), str(True), str([1, "a"]), repr("a\\n"))

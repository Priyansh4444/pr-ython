import shlex
s = shlex.shlex("a 'b c' d|e && f; # x\n g", posix=True, punctuation_chars=True)
print(list(s))
s = shlex.shlex("a-b=1 'b c' \"q\" # comment\nz", posix=True)
s.whitespace_split = True
s.commenters = ''
print(list(s), s.lineno)
s = shlex.shlex("x = 'y z'")
while True:
    t = s.get_token()
    if t == s.eof: break
    print(repr(t))
print(shlex.split("a 'b' c"), shlex.quote("a b"), shlex.join(["a", "b c"]))
try: list(shlex.shlex("'abc", posix=True))
except ValueError as e: print(e)

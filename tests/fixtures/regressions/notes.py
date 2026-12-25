"""Notes of exceptions, and the one that `dict` adds."""
error = ValueError("x")
error.add_note("one\ntwo")
error.add_note("")
print(error.__notes__)
try:
    error.add_note(5)
except TypeError as wrong:
    print(wrong)
try:
    print(KeyError().__notes__)
except AttributeError as wrong:
    print(wrong)


def five():
    yield 5


for pairs in ([1], [(1, 2, 3)], [None], five(), [[1]], "ab", ["a"], [1.5]):
    for function in (dict, {}.update):
        try:
            function(pairs)
        except Exception as wrong:
            print(repr(wrong), wrong.__notes__ if isinstance(wrong, TypeError) else "")

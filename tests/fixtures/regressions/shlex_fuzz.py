# shlex.split, quote and join on generated strings with quotes, escapes, comments and spaces;
# __import__ with literal names.
import shlex

state = 2024
alphabet = ["a", "b", " ", "  ", "\t", "\n", "'", '"', "\\", "#", "$", "é", "x y", "-", "=", "*", ";", "\r"]


def draw(n):
    global state
    state = (state * 1103515245 + 12345) % 2147483648
    return (state >> 8) % n


for _ in range(1500):
    text = "".join(alphabet[draw(len(alphabet))] for _ in range(draw(12)))
    for comments in (False, True):
        try:
            print(repr(text), comments, shlex.split(text, comments=comments))
        except ValueError as error:
            print(repr(text), comments, "ValueError", error)
    quoted = shlex.quote(text)
    print(quoted, shlex.split(quoted) == ([text] if text else [""]))

print(shlex.quote(""), shlex.quote("safe-path/x.txt"), shlex.quote("it's"), shlex.quote("a b"), shlex.quote("é"))
print(shlex.join(["ls", "-la", "my file", "", "it's"]), shlex.split("a 'b c' \"d\\\"e\" f\\ g"))
print(shlex.split("cmd # trailing", True), shlex.split("cmd # kept"), shlex.split(""), shlex.split("  "))
for bad in [None]:
    try:
        shlex.split(bad)
    except ValueError as error:
        print("ValueError", error)
print(__import__("os").path.basename("/a/b.txt"), __import__("os.path").sep, __import__("json").dumps([1]))

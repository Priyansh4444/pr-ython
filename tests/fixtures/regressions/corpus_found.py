# Cases where pr-ython once printed something CPython does not. Each was found by replaying
# agent tool calls (tools/corpus.py); the snippets here are synthetic reductions.
import json
import re
import subprocess

# re.sub: 0 replaces every match, a negative count replaces none.
for count in (-5, -1, 0, 1, 2, 10):
    print(count, repr(re.sub("a", "b", "aaa", count=count)), re.subn("a", "b", "aaa", count=count))
print(re.sub(r"(\d)", r"<\1>", "a1b22", count=-1), re.subn(r"\s+", " ", "a  b   c", count=1))

# json.dumps: with skipkeys every key may be dropped, which leaves `{}` with no newline.
print(repr(json.dumps({(1,): 2}, skipkeys=True, indent=2)))
print(repr(json.dumps({(1,): 2, "a": [1, {(2,): 3}]}, skipkeys=True, indent=2)))
print(repr(json.dumps({(1,): 2, "b": 1}, skipkeys=True, indent="\t")))
try:
    json.dumps({(1,): 2, "b": 1}, skipkeys=True, sort_keys=True)
except TypeError as e:
    print("TypeError", e)
print(repr(json.dumps({(1,): 2, (0,): 1}, skipkeys=True, sort_keys=True, indent=1)))
print(repr(json.dumps({3: 4, 1: 2, 2.5: None}, sort_keys=True, indent=1)))
print(repr(json.dumps({"x": {}, "y": [], "z": {(0,): 0}}, skipkeys=True, indent=0)))
print(repr(json.dumps({(1,): 2}, skipkeys=True)))

# CalledProcessError: 3.15 formats a non-zero status with repr(cmd), a signal with str(cmd).
for cmd, shell in ((["/bin/sh", "-c", "exit 1", "x"], False), ("exit 3", True), (["/bin/sh", "-c", "exit 7"], False)):
    try:
        subprocess.run(cmd, shell=shell, check=True)
    except subprocess.CalledProcessError as e:
        print(e, "|", repr(e), e.returncode, e.cmd)
try:
    subprocess.check_output(["/bin/sh", "-c", "kill -9 $$"])
except subprocess.CalledProcessError as e:
    print(e)

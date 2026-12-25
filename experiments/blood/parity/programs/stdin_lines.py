import sys
total = 0
first = input()
print("first:", first)
for line in sys.stdin:
    line = line.rstrip("\n")
    if line.isdigit(): total += int(line)
    else: print("text", repr(line))
print(total)
try: input()
except EOFError as e: print("EOF", e)

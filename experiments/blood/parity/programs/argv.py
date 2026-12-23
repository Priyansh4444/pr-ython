# argv: alpha beta 42
import sys
print(sys.argv, len(sys.argv), int(sys.argv[3]) + 1)
for i, a in enumerate(sys.argv[1:], 1): print(i, a.upper())

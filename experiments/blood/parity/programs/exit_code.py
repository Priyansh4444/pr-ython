import sys
print("before")
sys.stderr.write("warn\n")
print("to err", file=sys.stderr)
sys.exit(3)

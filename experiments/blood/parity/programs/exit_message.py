import sys
print("x")
try: sys.exit("fatal: bad")
finally: print("cleanup")

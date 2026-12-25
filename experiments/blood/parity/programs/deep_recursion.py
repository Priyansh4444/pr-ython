def f(n): return f(n + 1)
try: f(0)
except RecursionError as e: print(type(e).__name__, e)

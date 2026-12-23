def t(f):
    try: return f()
    except Exception as e: return f"{type(e).__name__}: {e}"
print(t(lambda: 1 / 0), t(lambda: 1 // 0), t(lambda: 1 % 0), t(lambda: 1.0 / 0), t(lambda: 1.5 % 0), t(lambda: 0 ** -1))
print(t(lambda: [1][5]), t(lambda: (1,)[5]), t(lambda: "a"[5]), t(lambda: {}["k"]), t(lambda: [].pop()), t(lambda: [1].pop(4)), t(lambda: {}[(1, 2)]))
print(t(lambda: int("x")), t(lambda: int("1.5")), t(lambda: float("z")), t(lambda: [].index(1)), t(lambda: "a".index("b")), t(lambda: [].remove(1)))
print(t(lambda: "a" + 1), t(lambda: 1 + "a"), t(lambda: [] + ()), t(lambda: None + 1), t(lambda: "a" - "b"), t(lambda: -"a"), t(lambda: 1 < "a"), t(lambda: [1] < [None]))
print(t(lambda: len(5)), t(lambda: iter(5)), t(lambda: {[]: 1}), t(lambda: {[1]}), t(lambda: "a".foo), t(lambda: None.x))
print(t(lambda: (lambda a: a)()), t(lambda: (lambda: 0)(1)), t(lambda: (lambda a, b: 0)()), t(lambda: undefined_name), t(lambda: chr(-1)), t(lambda: ord("ab")))
def f():
    try:
        try: raise ValueError("inner")
        finally: print("finally 1")
    except ValueError as e:
        print("caught", e, repr(e), e.args)
        raise KeyError("outer") from e
    finally: print("finally 2")
try: f()
except KeyError as e: print(e, repr(e), repr(e.__cause__), e.args[0])
try: pass
except Exception: print("no")
else: print("else")
def g():
    for i in range(3):
        try:
            if i == 1: continue
            if i == 2: return "ret"
            print("body", i)
        finally: print("cleanup", i)
print(g())
try: raise ValueError
except (TypeError, ValueError) as e: print(repr(e), str(e) == "")
try:
    try: 1 / 0
    except ZeroDivisionError: raise
except ArithmeticError as e: print("re", e)
try: assert 1 == 2, "msg"
except AssertionError as e: print("assert", e)
try: a, b = [1]
except ValueError as e: print(e)
try: a, b = [1, 2, 3]
except ValueError as e: print(e)
try: raise ValueError("a", 1)
except ValueError as e: print(e, repr(e))
def r():
    try: return "try"
    finally: return_value = 1
print(r())

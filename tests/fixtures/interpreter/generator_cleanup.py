# Generators that yield inside `with` and `finally`, and what send(), throw(), close() and giving them up do.
log = []
def note(*a): log.append(a); print(*a)
class M:
    def __init__(self, name, suppress=False, fail=None): self.name, self.suppress, self.fail = name, suppress, fail
    def __enter__(self):
        note("enter", self.name)
        if self.fail == "enter": raise ValueError("enter " + self.name)
        return self
    def __exit__(self, kind, value, tb):
        note("exit", self.name, kind and kind.__name__, value)
        if self.fail == "exit": raise KeyError(self.name)
        return self.suppress
def managed(n, **kw):
    with M("a", **kw) as a, M("b") as b:
        for i in range(n):
            got = yield i
            if got: note("got", got)
    note("after", n)
    return "done"
print(list(managed(2)))
for x in managed(3):
    if x == 1: break
else: print("never")
print("broke")
def early():
    for i, x in enumerate(managed(5)):
        if x == 1: return i, x
print(early())
try:
    for x in managed(2): raise ValueError("body")
except ValueError as e: print("caught", e, e.__context__)
g = managed(3)
print(next(g), g.send("hi"), g.send(None))
try: g.send("x")
except StopIteration as e: print("value", e.value)
g = managed(3); next(g)
print(g.close(), g.close(), next(g, "over"))
g = managed(2, suppress=True); next(g)
try: g.throw(ValueError("thrown"))
except StopIteration as e: print("suppressed", e.value)
g = managed(2); next(g)
try: g.throw(KeyError)
except KeyError as e: print("out", repr(e))
for kw in ({"fail": "enter"}, {"fail": "exit"}):
    try: print(list(managed(1, **kw)))
    except (ValueError, KeyError) as e: print(repr(e), repr(e.__context__))
def fin(n):
    try:
        for i in range(n):
            try:
                got = yield i
                if got == "raise": raise ValueError(i)
            except ValueError as e:
                note("handled", e); yield "handler"
            else: note("fine", i)
            finally:
                note("inner", i)
                yield "final"
    except GeneratorExit: note("exit"); raise
    finally: note("outer")
print(list(fin(2)))
g = fin(3); print(next(g), g.send("raise"), next(g), next(g), next(g)); print(g.close())
g = fin(3); next(g)
try: g.close()
except RuntimeError as e: print(e)
print(g.close())
def sub(n):
    try:
        while True:
            got = yield n
            print("sub got", got)
            if got == "end": return "sub done"
            n += 1
    except ValueError as e:
        print("sub caught", e)
        yield "recovered"
        return "after error"
    finally: print("sub finally")
def outer(n):
    try:
        r = yield from sub(n)
        print("r", r)
        r = yield from [1, 2]
        print("r", r)
    finally: print("outer finally")
    return 5
g = outer(1)
print(next(g), g.send("a"), g.send("end"), next(g))
try: next(g)
except StopIteration as e: print(e.value)
g = outer(1); next(g); print(g.throw(ValueError("v")), next(g)); g.close()
g = outer(1); next(g); g.close(); print("closed")
g = outer(1); next(g)
try: g.throw(TypeError("t"))
except TypeError as e: print("T", e)
g = outer(1); g.close(); print(list(g))
g = outer(1)
try: g.send(3)
except TypeError as e: print(e)
print(next(g)); g.close()
g = outer(1)
try: g.throw(ValueError("start"))
except ValueError as e: print(e)
print(list(g))
def whole():
    x = (yield 1)
    (yield x)
    y = z = (yield (2, 3))
    print(x, y, z)
g = whole(); print(next(g), g.send("x"), next(g), next(g, "end"))
def ctl(n):
    for i in range(n):
        try:
            if i == 1: continue
            if i == 3: break
            yield i
        finally: print("f", i)
    else: print("else")
    try:
        yield "t"
        return "ret"
    finally:
        print("last")
def run():
    v = yield from ctl(5)
    return v
g = run()
try:
    while True: print(next(g))
except StopIteration as e: print(e.value)
def replace():
    try:
        try: yield 1
        finally:
            raise KeyError("in finally")
    except KeyError as e: print(repr(e), repr(e.__context__)); yield 2
g = replace(); next(g); print(g.throw(ValueError("first"))); g.close()
def swallow():
    while True:
        try: yield 1
        except GeneratorExit: return "swallowed"
g = swallow(); next(g); print(g.close())
def stop():
    try: yield 1
    finally: pass
g = stop(); next(g)
try: g.throw(StopIteration("s"))
except RuntimeError as e: print(e, repr(e.__cause__))
def user():
    try: raise KeyError("outer")
    except KeyError:
        g = stop(); next(g)
        try: g.throw(ValueError("in"))
        except ValueError as e: print(repr(e.__context__))
user()
def me():
    try: next(it)
    except ValueError as e: print(e)
    try: it.send(None)
    except ValueError as e: print(e)
    yield 1
it = me(); print(list(it))
print(next((x for x in (1, 2)), 0), (x for x in ()).close())

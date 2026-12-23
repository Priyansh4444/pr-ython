def count(n):
    i = 0
    while i < n:
        yield i
        i += 1
print(list(count(4)), sum(count(5)), [x for x in count(3)])
def fib():
    a, b = 0, 1
    while True:
        yield a
        a, b = b, a + b
f = fib(); print([next(f) for _ in range(10)])
def chain(*its):
    for it in its: yield from it
print(list(chain([1], "ab", count(2))))
def echo():
    got = yield "first"
    while got: got = yield got * 2
e = echo(); print(next(e), e.send(5), e.send("a"))
def fin():
    try: yield 1
    finally: print("closed")
for x in fin(): print(x)
def tree(t):
    if t:
        yield from tree(t[0]); yield t[1]; yield from tree(t[2])
print(list(tree(((None, 1, None), 2, (None, 3, None)))))
def ret():
    yield 1
    return "r"
def outer():
    r = yield from ret()
    yield r
print(list(outer()))

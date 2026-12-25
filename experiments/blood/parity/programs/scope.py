x = 1
def f():
    try: print(x)
    except UnboundLocalError as e: print(e)
    x = 2
    print(x)
f(); print(x)
def g():
    def h(): return z
    try: h()
    except NameError as e: print(e)
    z = 5
    return h()
print(g())
class C:
    x = 10
    y = [x for _ in range(2)]
    def get(self): return x
print(C.y, C().get(), C.x)
len_ = len
def len(x): return 99
print(len([1]), len_([1]))
del len
print(len([1]))
for i in range(3): pass
print(i)
def many(): 
    if False: q = 1
    return q
try: many()
except UnboundLocalError as e: print(e)

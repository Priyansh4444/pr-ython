src = "import json\ndef edit(a, b=2):\n    global hits\n    hits += 1\n    return a + b + base\nk = [edit(i) for i in range(3)]\nclass P:\n    z = 4\n    def m(self): return self.z + base\nprint(__name__, k, P, P().m())\nlen = 3\n"
base = 10
hits = 0
exec(src.split("print")[0])
print(edit(1), hits, k, P, P().m(), json.dumps([1]))
exec("base = 100\nnew = base + 1")
print(base, new, edit(5), P().m())
print(eval("base * 2 + max(k)"), eval(" [x + base for x in range(2)]"), eval("'doc'"), eval("5"))
r = exec("len = lambda x: 'mine'"); print(r, len([1]))
print(globals()['base'])

ns = {}
exec("import re\nW = [1, 2]\ndef f(x):\n    return re.sub('a', 'b', x) * len(W)", ns)
print(ns['W'], ns['f']('abca'))
g = {'re': 5, 'q': [1]}
exec(compile("q.append(re)\nz = q[:]\nclass A: pass\nprint(A, A.__module__, A())" .split(', A())')[0] + ")", "<x>", "exec"), g)
print(g['z'], g['q'])
print(eval("q + z", g), eval(compile("len(z)", "f", "eval"), g))
exec("print('hi')", {})
for s in ("1+1", "abs(-3)", "nope", "1/0", "[][1]"):
    try: print(s, eval(s))
    except Exception as e: print(type(e).__name__, e)

d = {'a': 4}
exec("b = a * 2\ndel a", d)
print(d['b'])
try: print(d['a'])
except KeyError as e: print('no', e)

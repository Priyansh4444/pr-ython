import ast
src = '''"""Doc
    string.

      more
    """
import os, sys as s
from . import x
from .a.b import (c as d, e)
@dec(1)
def f(a, /, b: int = 2, *args, k=3, **kw) -> str:
    """  f doc
        second	tab
          third

    """
    x = [i for i in range(10) if i % 2]
    return f"{a!r:>{b}} {x=}"

class C(Base, metaclass=M):
    y: int = 5
    async def g(self):
        "one line"
        await self.z
try:
    pass
except (A, B) as e:
    raise X from e
finally:
    del q[1:2, ...]
print(-1.5, 0x10, 1_000, "a" "b", b"x", None, True, not a or b and c, a < b <= c)
'''
t = ast.parse(src)
print(t)
print(t.body[0], type(t), type(t).__name__, repr(ast.Name), ast.Name)
for n in ast.walk(t):
    print(type(n).__name__, getattr(n, "lineno", None), getattr(n, "name", None), n._fields)
print(ast.get_docstring(t))
for n in t.body:
    if isinstance(n, (ast.FunctionDef, ast.ClassDef, ast.AsyncFunctionDef)):
        print(repr(ast.get_docstring(n)), repr(ast.get_docstring(n, clean=False)))
        print(ast.get_source_segment(src, n))
        print([c.__class__.__name__ for c in ast.iter_child_nodes(n)])
        print([k for k, v in ast.iter_fields(n)])
        print([a.arg for a in getattr(n, "args", ast.arguments()).args])
print(ast.dump(t, indent=2))
print(ast.dump(t.body[-1], annotate_fields=False))
print(ast.dump(t.body[-1], False, True))
print(ast.dump(t.body[3], indent="\t", show_empty=True))
print(ast.get_source_segment(src, t.body[4].body[1], padded=True))
n = ast.Name("x", ast.Load())
print(n, ast.dump(n), n.id, n.ctx, hasattr(n, "lineno"), n._attributes, n.end_lineno)
print(ast.dump(ast.Call(func=ast.Name(id="f"), args=[ast.Constant(1), ast.Constant("x", kind="u")])))
print(ast.Module(body=[], type_ignores=[]), ast.dump(ast.Return()), ast.Return().value)
print(isinstance(n, ast.expr), isinstance(n, ast.AST), isinstance(n, ast.stmt), issubclass(ast.Add, ast.operator))
n.id = "z"; n.extra = 5
print(n.id, n.extra, vars(n).keys())
print(ast.Name == type(n), ast.Name in {ast.Name: 1}, {type(x) for x in [n]} == {ast.Name})
for s in ["1", "-1", "+2.5", "[1, 'a', (2,), {3: None}]", "{1}", "  'x'", "b'q'", "...", "(1, 2)", "{}", "-0", "-5000000000000000000000"]:
    print(repr(ast.literal_eval(s)))
print(ast.literal_eval(ast.parse("[1,2]", mode="eval")), ast.literal_eval(ast.Constant(4)))
for s in ["a", "f(1)", "1 + ", "[1, x]", "1 + 2", "'a' + 'b'", "", "not 1", "-'a'"]:
    try:
        print(ast.literal_eval(s))
    except (ValueError, SyntaxError) as e:
        print(type(e).__name__, e)
for s in ["def f(:\n pass", "x = (1,\n", "  x = 1\n y=2", "if 1:\nx", "a b", "if 1:\n\tx\n        y"]:
    try:
        ast.parse(s)
    except SyntaxError as e:
        print(type(e).__name__, e, e.args, e.msg, e.lineno, e.offset, e.text, e.filename, e.end_lineno, e.end_offset)
    try:
        ast.parse(s, "dir/foo.py")
    except IndentationError as e:
        print("indent", e, repr(e))
    except SyntaxError as e:
        print("syntax", e, repr(e))
print(isinstance(IndentationError("x"), SyntaxError))
print(ast.parse("x = 1\n", filename="f", mode="exec").body[0].targets[0].id)

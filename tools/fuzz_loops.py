"""Generates random loops that fill, search and empty lists, dicts and sets, and read and set the attributes
and items of objects. They mix types and fail now and then, so that native code has to leave loops halfway.
"""

from fuzzing import write_programs

NUMBERS = ["i", "i*3", "i%7", "x", "x+i", "i*0.5", "j", "y", "i-5", "x%11", "(i*7919)%101", "i//2", "i==3"]
KEYS = [*NUMBERS, *NUMBERS, "w", "w", "c", "'k'", "None", "(i,j)", "(x%5,w)", "(i%3,'a',i%2)", "f'{i%9}'", "name", "-i", "i%5+0.0"]
DICTS = ["d", "e", "dd", "df", "cnt", "od"]
ATTRS = ["o.a", "o.b", "u.a", "u.b", "o.at.a", "o.at.b", "o.twice"]
ODD = ["i<<60", "'s'", "None", "2.5", "(1,2)", "[i]", "[]", "[x, w]", "[i, 'a', x]", "[name, j]", "[i%3, 2.5, None]", "[o, w]"]
# Loops over what no variable names, or only in part.
HELD = ["row in rows", "row in rows[1:]", "row in rows[i%3:-1]", "rec in recs", "rec in recs[:2]", "o in u.kids", "u in o.kids[1:]", "row in [rows, rows][i%2]"]
HELD += ["j, row in enumerate(rows)", "row, rec in zip(rows, recs)", "a, b in zip(rows[:3], u.kids)", "v in row", "k in rec", "k, v in rec.items()", "w in o.name", "v in o.row"]
OBJECTS = ["o", "u", "o", "u", "o.at", "u.at"]


def method(r):
    """A call whose value is a number."""
    o, n = r.choice(OBJECTS), lambda: r.choice(NUMBERS)
    return r.choice(
        [f"{o}.get()", f"{o}.get()", f"{o}.same({n()})", f"{o}.mix({n()}, {r.choice(OBJECTS)})", f"{o}.mix({n()}, {o}, {n()})"]
        + [f"{o}.pick({n()})", f"{o}.nest({n()})", f"{o}.over({n()})", f"part({o})", f"part({o}, {n()})", f"part({o}.at, 2)", f"{o}.bump()"]
    )


def effect(r):
    """A call for what it does to an object."""
    o, n = r.choice(OBJECTS), r.choice(NUMBERS)
    return r.choice(
        [f"{o}.add({n})", f"{o}.add({n})", f"{o}.top({n})", f"{o}.both({n})", f"{o}.name(w)", f"{o}.link({r.choice(OBJECTS)})"]
        + [f"put({o}, {n})", f"{o}.get()", f"{o}.same(w)", f"{o}.none()", f"{o}.bump()"]
    )


def key(r):
    return r.choice(KEYS)


def number(r):
    if r.random() < 0.25:
        return f"{r.choice(DICTS)}.get({key(r)},{r.choice(['0', '1', '0.5', 'i', 'x'])})"
    if r.random() < 0.08:
        return f"{r.choice(DICTS)}[{key(r)}]"
    if r.random() < 0.1:
        return f"len({r.choice([*DICTS, 's', 'l', 'm', 'q'])})"
    if r.random() < 0.15:
        return r.choice(ATTRS) if r.random() < 0.5 else item(r)
    if r.random() < 0.15:
        return method(r)
    return r.choice(NUMBERS)


def item(r):
    """An item of a row or record, or of a list or dict that an object holds."""
    return r.choice(
        ["row[0]", "row[1]", "row[-1]", "row[i%2]", "row[j]", "rec['n']", "rec['x']", "rec['n']", "rec[w]", "rows[i%5][0]", "rows[i%5][1]"]
        + ["recs[i%4]['n']", "recs[0]['x']", "o.row[0]", "u.row[i%2]", "o.rec['n']", "o.at.rec['x']", "rec['in']['n']", "row[2][0]", "o.kids[i%3].a"]
    )


def items(r):
    t = r.randrange(10)
    if t < 3:
        return [f"{item(r)} = {value(r)}"]
    if t < 7:
        return [f"{item(r)} {r.choice(['+=', '-=', '+=', '*='])} {number(r)}"]
    if t == 7:
        return [r.choice(["row = rows[i%5]", "rec = recs[i%4]", "row = o.row", "rec = o.rec", "o.row = row", "u.rec = rec", "row = [i, x, [j]]", "rec['in'] = rec"])]
    if t == 8:
        return [r.choice(["rows[i%5] = [i, 0.5, [1]]", "rows.append(row[:3]) if len(rows) < 9 else rows.pop()", "o.kids[1] = u", "row[0], row[1] = row[1], row[0]", "recs[1] = dict(recs[0])"])]
    return [f"x = {item(r)}", "if not isinstance(x, int) or x > 10**9 or x < -10**9: x = 3"]


def attribute(r):
    if r.random() < 0.3:
        return [effect(r)]
    if r.random() < 0.05:
        return [r.choice(["if i == 333: o.get = lambda: 7", "if i == 333: P.same = P.over", "if i == 333: o = Q(x, i)", "if i == 333: u = Q(2, 3)"])]
    if r.random() < 0.1:
        return [r.choice(["x = sum(p.a for p in pts)", "y = max(p.mix(i, o) for p in pts)", "l.append([p.tag for p in pts])", "v = [p.get() for p in pts if p.b]"])]
    t = r.randrange(12)
    target = r.choice(ATTRS[:-1]) if r.random() < 0.95 else "o.twice"
    if t < 5:
        return [f"{target} = {value(r)}"]
    if t < 9:
        return [f"{target} {r.choice(['+=', '-=', '+='])} {number(r)}"]
    if t == 9:
        return [r.choice(["o.at = u", "o.at = o", "u = o", "o = u", "o = P(i, x)", "u = P(0.5, i)", "o.new = i", "u.at = o.at"])]
    if t == 10:
        return [r.choice(["del o.a", "o = None", "o.tag = w", "u.tag = o.tag", "v = o.at"]) if r.random() < 0.3 else "o.tag = name"]
    return [r.choice(["l.append(o.at)", "l.append(o.tag)", "s.add(o.tag)", "cnt[o.tag] += 1", "d[o.tag, i%5] = u.at", "x = o.a", "y = u.b"])]


def assignment(r):
    """Of what is no number, or of a number that only the interpreter can work out."""
    a, b = r.sample(["x", "y", "j", "v", "t", "n", "a", "b"], 2)
    one = r.choice([key(r), key(r), f"({number(r)}, {key(r)})", "o.at", "t", "n", "a", "name", "[i]", "[]", "[x, w]", "[t, n]", "[i, 'a', i%7]", "str(i)", "dd"])
    two = r.choice(["p", "(p, i)", f"({key(r)}, {number(r)})", f"{b}, {a}", "i, p", "t, n", "divmod(i, 7)", "u.a, u.b"])
    call = r.choice(["len(str(i))", "int('7')", "twice(i)", "twice(x)", "twice(w)", "odd(i)", "odd(x)", "max(i, 3)", "min(l or q or [1], key=str)"])
    t = r.randrange(10)
    if t < 3:
        return [f"{a} = {one}"]
    if t < 6:
        return [f"{a}, {b} = {two}"]
    if t < 8:
        return [f"{a} = {call}"]
    if t == 8:
        return [r.choice([f"{a} = {b} = {one}", f"{a}: int = {call}", f"{a}, o.b = {two}", f"({a}, {b}), o.tag = p, w"])]
    return [r.choice(["m[0], m[-1] = m[-1], m[0]", "if len(l) > 1: l[0], l[1] = l[1], l[0]", "p = (i, w)", "if i % 50 == 7: p = (w, 0.5)"])]


def value(r):
    return r.choice(ODD) if r.random() < 0.04 else number(r) if r.random() < 0.85 else key(r)


def condition(r):
    t = r.randrange(9)
    if t < 3:
        return f"{key(r)} {r.choice(['in', 'not in'])} {r.choice([*DICTS, 's', 's', 'g'])}"
    if t == 3:
        return r.choice([*DICTS, "s", "l", "not q", "not s", "not l"])
    if t == 4:
        return f"{condition(r)} {r.choice(['and', 'or'])} {condition(r)}"
    if r.random() < 0.3:
        whole = ["w", "w", "c", "b", "name", "o.tag", "u.tag", "'cat'", "'a'", "''"]
        same = ["t is None", "t is not None", "o is u", "o.at is not o", "v is None", "a is None", "p is None"]
        return r.choice([f"{r.choice(whole)} {r.choice(['==', '!=', '==', '<', '>='])} {r.choice(whole)}", r.choice(same)])
    return f"{number(r)} {r.choice(['<', '>', '==', '!=', '<='])} {number(r)}"


def statement(r, depth, loops):
    if r.random() < 0.2:
        return attribute(r)
    if r.random() < 0.15:
        return assignment(r)
    if r.random() < 0.2:
        return items(r)
    if depth < 2 and r.random() < 0.1:
        loop = r.choice(HELD)
        return [f"for {loop}:", *indent(block(r, depth + 1, True))]
    t = r.randrange(26)
    d = r.choice(DICTS)
    if t < 3:
        return [f"{d}[{key(r)}] = {value(r)}"]
    if t < 6:
        return [f"{r.choice(['dd', 'cnt', 'df', 'dd', d])}[{key(r)}] {r.choice(['+=', '+=', '-=', '*='])} {number(r)}"]
    if t < 8:
        return [f"s.{r.choice(['add', 'add', 'discard'])}({key(r)})"]
    if t < 10:
        return [f"{r.choice(['l', 'l', 'm', 'q'])}.append({value(r)})"]
    if t == 10:
        return [f"{d}.pop({key(r)}, None)"]
    if t == 11:
        k = key(r)
        return [f"if {k} in {d}: {r.choice([f'del {d}[{k}]', f'{d}.pop({k})', f'{d}[{k}] = {number(r)}'])}"]
    if t == 12:
        return [f"if q and len(q) > {r.randrange(4)}: {r.choice(['x = q.pop()', 'q.pop()'])}"]
    if t == 13:
        return [f"g[{key(r)}].append({value(r)})"]
    if t == 14:
        return [f"{r.choice(['e', 'od', 'h'])}.setdefault({key(r)}, []).append({value(r)})"]
    if t == 15:
        return [f"h[{key(r)}].add({key(r)})" if r.random() < 0.3 else f"hs[{key(r)}].add({key(r)})"]
    if t == 16:
        return [f"{r.choice('xy')} = {number(r)}"]
    if t == 17:
        return [f"x {r.choice(['+=', '-=', '='])} {number(r)}", "if x > 10**9 or x < -10**9: x = 3"]
    if t == 18:
        return [f"if l: l[{r.choice(['0', '-1', 'i%len(l)'])}] = {value(r)}"]
    if t == 19:
        return [r.choice(["l = []", "l = [i, x]", "m = [w]", "q = [x, i, 2]", "l = [q, l]", "s = set()", "s = {1, 2}", f"{r.choice('de')} = {{}}", "m = l", "l = list(m)", "e = d"])]
    if t == 20 and loops:
        return [f"if {condition(r)}: {r.choice(['break', 'continue'])}"]
    if t == 21:
        return [r.choice([f"assert {condition(r)} or True", f"s.remove({key(r)})", f"del {d}[{key(r)}]"]) if r.random() < 0.3 else "pass"]
    if t == 22 and depth < 2:
        source = r.choice([f"range({r.randrange(1, 12)})", "l[:20]", "words[:9]", "list(d)[:9]", "reversed(l[:20])", "reversed(m)", "reversed(q)", "m", "d", "dd.values()", "text"])
        target = r.choice(["w", "c"]) if source in ("words[:9]", "text", "d", "list(d)[:9]") else r.choice(["j", "y", "v"])
        return [f"for {target} in {source}:", *indent(block(r, depth + 1, True))]
    if t >= 23 and depth < 3:
        lines = [f"if {condition(r)}:", *indent(block(r, depth + 1, loops))]
        if r.random() < 0.5:
            lines += ["else:", *indent(block(r, depth + 1, loops))]
        return lines
    return [f"s.add({key(r)})"]


def indent(lines):
    return ["    " + line for line in lines]


def block(r, depth, loops):
    return [line for _ in range(r.randrange(1, 4)) for line in statement(r, depth, loops)]


SETUP = """\
u=P(3, 0.5); u.at=u; u.tag='u'; o=P(1, 2); o.at=u; o.tag='o'
x=1; y=2.5; i=0; j=0; w='a'; c='b'; v=0; name='total'; text='hello world'
words='the cat sat on the mat and a cat ran to the hat of a man'.split()*6
d={}; e={1: 2, 2: 3}; dd=defaultdict(int); df=defaultdict(float); cnt=Counter(); od=OrderedDict()
g=defaultdict(list); h={}; hs=defaultdict(set); s=set(); l=[]; m=[1, 2, 3]; q=[5, 6, 7]
pts=[P(k, k%3) for k in range(60)]; t=None; n=0; a=1; b='z'; p=(3, 'three'); k=0
rows=[[k, k*0.5, [k]] for k in range(5)]; recs=[{'n': k, 'x': 0.5, 'a': 1, 'the': 2, 'in': {'n': k}} for k in range(4)]; row=rows[0]; rec=recs[0]
for z in (o, u): z.row, z.rec, z.kids = rows[1], recs[1], [o, u, P(5, 6)]""".split("\n")
SHOW = """\
class P:
    def __init__(self, a, b): self.a, self.b, self.at, self.tag = a, b, self, 'p'
    def __repr__(self): return f'P({self.a!r}, {self.b!r})'
    @property
    def twice(self): return self.a * 2
    @twice.setter
    def twice(self, value): self.a = value
    def get(self): return self.a
    def same(self, value): return value
    def mix(self, value, other, by=2):
        d = self.a - other.b
        return d * by + value
    def pick(self, value):
        if value > self.a: return self.b
        elif value == 3: return value
        return self.a
    def nest(self, value): return self.same(value) + self.at.get()
    def over(self, value): return 100 // (value - 3)
    def add(self, value): self.a += value
    def top(self, value):
        if value > self.b: self.b = value
    def both(self, value):
        self.a += value
        self.b -= 1
    def name(self, tag): self.tag = tag
    def link(self, other): self.at = other
    def none(self): pass
    def bump(self):
        self.b += 1
        return self.b
class Q(P):
    def get(self): return -self.b
    def add(self, value): self.b += value
def part(p, k=3): return p.a * k + p.b
def put(p, value): p.b = value
def twice(x): return x * 2
def odd(x): return x if x % 5 else None
def show(*things):
    for thing in things:
        if isinstance(thing, set): thing = sorted(map(repr, thing))
        elif isinstance(thing, dict) and thing and any(isinstance(v, set) for v in thing.values()): thing = {k: sorted(map(repr, v)) for k, v in thing.items()}
        text = repr(thing)
        print(type(thing).__name__, len(text), text[:300])""".split("\n")


def program(r):
    heads = ["for i in range(400):", "for i in range(1500):", "for w in words:", "for i, w in enumerate(words):", "for c in text*40:", "for i in reversed(range(900)):", "for i in reversed(list(range(900))):", "for w in reversed(words):", "while i < 500:"]
    body = []
    for _ in range(r.randrange(1, 4)):
        head = r.choice(heads)
        lines = [line for _ in range(r.randrange(1, 6)) for line in statement(r, 0, False)]
        if head.startswith("while"):
            lines.insert(0, "i += 1")
        if "i" not in head.split(" in ")[0]:
            lines.insert(r.randrange(len(lines) + 1) if not lines[0].startswith("if") else 0, "i += 1") if all(not x.startswith((" ", "if", "for", "else")) for x in lines) else lines.insert(0, "i += 1")
        if r.random() < 0.6:
            lines = ["try:", *indent(lines), "except (KeyError, IndexError, TypeError, AttributeError, RuntimeError) as error: bad.append(repr(error)[:60])"]
        body += [head, *indent(lines)]
    everything = "d, e, dd, df, cnt, od, g, h, hs, s, l, m, q, x, y, i, j, w, c, v, o, u, t, n, a, b, p, k, rows, row, len(bad), bad[:5]"
    lines = ["from collections import defaultdict, Counter, OrderedDict", *SHOW]
    if r.random() < 0.6:
        lines += ["def run():", *indent([*SETUP, "bad = []", *body, f"show({everything})"]), "run()"]
        if r.random() < 0.4:
            lines.append("run()")
    else:
        lines += [*SETUP, "bad = []", *body, f"show({everything})"]
    return "\n".join(lines) + "\n"


if __name__ == "__main__":
    write_programs(__doc__, program)

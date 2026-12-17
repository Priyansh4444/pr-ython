#!/usr/bin/env python3
"""Compares random programs that fill, empty and combine dicts and sets with CPython, above all
the order of a set's members.

fuzz_tables.py BINARY SEED COUNT"""

import os
import random
import shutil
import subprocess
import sys
import tempfile
from collections import Counter

CPYTHON = os.environ.get("CPYTHON") or shutil.which("python3")


def dict_program(r):
    n = r.choice([3, 6, 9, 12, 40, 300, 3000])
    kind = r.choice(["i", "i*8", "i*1024", "f'k{i}'", "(i%7,i)", "i/2", "-i", "f'{i:>20}'", "i<<40", "(str(i),)"])
    L = [
        "def key(i): return " + kind,
        "d={}",
        "e={}",
        "def show():",
        "    print(len(d),len(e),list(d.items())[:20],list(reversed(d))[:5],list(e)[-5:],sum(1 for k in d if k in e),d==e)",
    ]
    for _ in range(r.randrange(4, 16)):
        a = r.randrange(n)
        b = r.randrange(n)
        lo, hi = min(a, b), max(a, b)
        t = r.randrange(15)
        L.append(
            [
                f"for i in range({lo},{hi}): d[key(i)]=i",
                f"for i in range({lo},{hi}): d.pop(key(i),None)",
                f"for i in range({lo},{hi}):\n    if key(i) in d: del d[key(i)]",
                f"for i in range({lo},{hi}): e[key(i)]=d.get(key(i),-1)",
                f"for i in range({hi},{lo},-1): e.pop(key(i),0)",
                f"while len(d)>{lo}: d.popitem()",
                f"while len(d)>{lo}: del d[next(iter(d))]",
                f"d.update(e)",
                f"d=dict(d)",
                f"e=d.copy()",
                f"for i in range({lo},{hi}): d.setdefault(key(i),[]) if i%3 else d.pop(key(i),None)",
                f"k=key({a})\nfor i in range(200):\n    d[k]=i\n    d.pop(k)",
                f"d={{k:v for k,v in d.items() if v!={a}}}",
                f"for i in range({lo},{hi}):\n    d[key(i)]=i\n    if len(d)>{lo // 2 + 1}: d.pop(next(iter(d)))",
                f"e|={{key(i):i for i in range({lo},{hi})}}",
            ][t]
        )
        L.append("show()")
    return "\n".join(L)


def val(r, k):
    c = r.random()
    if k == 0:
        return str(r.randrange(40))
    if k == 1:
        return str(
            r.choice(
                [
                    r.randrange(-50, 50),
                    r.randrange(0, 1 << 12) * 8,
                    r.randrange(1 << 40),
                    -r.randrange(1 << 63),
                    r.randrange(1 << 70),
                    (1 << 61) - 1,
                    (1 << 61) - 2,
                    -1,
                    -2,
                ]
            )
        )
    if k == 2:
        return repr(
            r.choice(
                [
                    r.randrange(20) / 2,
                    r.random() * 10 ** r.randrange(-5, 20),
                    float("%de%d" % (r.randrange(9), r.randrange(-300, 300))),
                    -0.0,
                    0.5,
                    0.25,
                ]
            )
        )
    if k == 3:
        return (
            f"({r.randrange(10)}, {r.randrange(10)})"
            if c < 0.7
            else r.choice(["()", "(1,)", "(None, 2.5)", "((1, 2), 3)", "(-1, -1, -1)", "(True, 1<<65)"])
        )
    return val(r, r.randrange(4)) if c < 0.9 else r.choice(["None", "True", "False", "float('inf')", "-float('inf')"])


def set_program(r):
    k = r.randrange(5)
    v = lambda: val(r, k)
    names = ["a", "b", "c"]
    L = ["def show(s,n=0): print(n,len(s), list(s))"]

    def items(n):
        return [v() for _ in range(n)]

    def source():
        c = r.randrange(9)
        n = r.choice([0, 1, 3, 4, 5, 8, 20, 60])
        xs = items(n)
        j = ", ".join(xs)
        return [
            f"set([{j}])",
            f"{{{j}}}" if xs else "set()",
            f"set(dict.fromkeys([{j}]))",
            f"set(x for x in [{j}])",
            f"{{x for x in [{j}]}}",
            f"frozenset([{j}])",
            f"set({r.choice(names)})",
            f"set(range({r.randrange(200)}))",
            f"frozenset({r.choice(names)})",
        ][c]

    L += ["a=set();b=set();c=set()"]
    for n in names:
        L.append(f"{n}={source()}")
    L.append("a=set(a)")
    for _ in range(r.randrange(5, 40)):
        x, y, z = r.choice(names), r.choice(names), r.choice(names)
        t = r.randrange(18)
        if t == 0:
            L.append(f"{x}={y}{r.choice('|&-^')}{z}")
        elif t == 1:
            L.append(f"{x}=set({x}); {x}{r.choice('|&-^')}={y}")
        elif t == 2:
            L.append(f"{x}=set({x}); {x}.add({v()})")
        elif t == 3:
            L.append(f"{x}=set({x}); {x}.discard({v()})")
        elif t == 4:
            L.append(f"{x}=set({x})\nwhile len({x})>{r.randrange(30)}: print({x}.pop(), end=' ')")
        elif t == 5:
            L.append(
                f"{x}=set({x}); {x}.update({', '.join(r.choice([y, '[' + ', '.join(items(4)) + ']', 'range(' + str(r.randrange(90)) + ')', 'dict.fromkeys(' + z + ')']) for _ in range(r.randrange(3)))})"
            )
        elif t in (6, 7):
            m = r.choice(["union", "intersection", "difference", "symmetric_difference"])
            k2 = 1 if m[0] == "s" else r.randrange(3)
            L.append(
                f"{x}={y}.{m}({', '.join(r.choice([z, '[' + ', '.join(items(5)) + ']', 'dict.fromkeys(' + z + ')', 'range(30)']) for _ in range(k2))})"
            )
        elif t in (8, 9):
            m = r.choice(["intersection", "difference", "symmetric_difference"])
            k2 = 1 if m[0] == "s" else r.randrange(3)
            L.append(
                f"{x}=set({x}); {x}.{m}_update({', '.join(r.choice([z, x, '[' + ', '.join(items(5)) + ']', 'dict.fromkeys(' + z + ')', 'range(30)']) for _ in range(k2))})"
            )
        elif t == 10:
            L.append(f"{x}={y}.copy()")
        elif t == 11:
            L.append(f"{x}=set({x})\nfor i in list({x})[:{r.randrange(40)}]: {x}.remove(i)")
        elif t == 12:
            L.append(f"{x}=set({x})\nfor i in range({r.randrange(300)}): {x}.add(i*{r.choice([1, 3, 8, 64, 1000])})")
        elif t == 13:
            L.append(f"{x}={source()}")
        elif t == 14:
            L.append(f"print({x}<={y},{x}<{y},{x}=={y},{x}>={y},{x}.issubset({y}),{x}.isdisjoint({y}),{v()} in {x})")
        elif t == 15:
            L.append(f"for q in {{{', '.join(items(r.choice([1, 3, 5, 9])))}}}: print(q,end=';')")
        elif t == 16:
            L.append(f"print({x}); {x}=set({x}); {x}.clear()")
        else:
            L.append(f"print([q for q in {x} if q])")
        L.append(f"show({x},{len(L)})")
    L.append("show(a);show(b);show(c)")
    return "\n".join(L)


def run(command, file):
    done = subprocess.run([*command, file], capture_output=True, text=True, timeout=60)
    return done.returncode, done.stdout, done.stderr


def main():
    binary, seed, count = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
    native, bad, reasons = 0, 0, Counter()
    with tempfile.TemporaryDirectory() as directory:
        file = os.path.join(directory, "program.py")
        for number in range(seed, seed + count):
            chance = random.Random(number)
            source = (set_program if number % 2 else dict_program)(chance)
            with open(file, "w") as out:
                out.write(source)
            expected, got = run([CPYTHON], file), run([binary, "--native"], file)
            if "PRY006" in got[2]:
                reasons[got[2].split("natively:")[1].split("\n")[0].strip()] += 1
                continue
            native += 1
            if expected[:2] != got[:2]:
                bad += 1
                print("seed", number, expected[2][-200:], got[2][-200:])
    print(f"programs {count} native {native} bad {bad}", dict(reasons))
    return bad > 0


if __name__ == "__main__":
    sys.exit(main())

import sys
def ev(s):
    st = []
    ops = {"+": lambda a, b: a + b, "-": lambda a, b: a - b, "*": lambda a, b: a * b, "/": lambda a, b: a / b}
    for t in s.split():
        if t in ops: b, a = st.pop(), st.pop(); st.append(ops[t](a, b))
        else: st.append(float(t) if "." in t else int(t))
    return st[-1]
for e in ("3 4 + 2 *", "1 2 3 * + 4 -", "7 2 /", "1.5 2 *"): print(e, "=", ev(e))
try: ev("+")
except IndexError as x: print("error:", x)

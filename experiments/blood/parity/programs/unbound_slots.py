# A local that was never assigned must raise, whatever an earlier call left in the same registers.
class Maybe:
    def __init__(self, on):
        if on:
            kept = on
        try:
            self.kept = kept
        except UnboundLocalError as e:
            self.kept = str(e)

    def pick(self, on):
        if on:
            a = 1
            b = [2]
        return (a, b)

    def fill(self, on):
        x = on
        y = [on]
        z = (on, y)
        return z


class Strict:
    def __init__(self, on):
        if on:
            kept = on
        self.kept = kept


def pick(on):
    if on:
        a = 1
        b = [2]
    return (a, b)


def fill(on):
    x = on
    y = [on]
    z = (on, y)
    return z


def loop(rows):
    for row in rows:
        last = row
    return last


def attempt(f, *args):
    try:
        return f(*args)
    except UnboundLocalError as e:
        return str(e)


def direct(which, m):
    # Every way a compiled function enters another one, after a call that dirtied the registers.
    if which == 0:
        fill(7)
        return pick(False)
    if which == 1:
        m.fill(7)
        return m.pick(False)
    if which == 2:
        fill(7)
        return Strict(False).kept
    if which == 3:
        pick(True)
        return loop([])
    if which == 4:
        m.pick(True)
        return m.pick(False)
    return Maybe(False).kept


m = Maybe(True)
print(m.kept, m.pick(True), pick(True), loop([1, 2]))
for round in range(3):
    for which in range(6):
        print(which, attempt(direct, which, m))

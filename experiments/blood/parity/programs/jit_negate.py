"""-(-2**63) needs a 64th bit. An interpreter without larger integers has to refuse this, not to print a negative number."""


def negate(xs):
    out = 0
    for x in xs: out = -x
    return out


print(negate([5, -7, 3] * 300))
print(negate([5, -7, 3] * 300 + [-9223372036854775807 - 1]))

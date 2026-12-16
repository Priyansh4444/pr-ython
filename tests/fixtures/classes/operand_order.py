# The right operand goes first when its class refines that of the left one. For arithmetic it
# must also define the reflected method anew.
class A:
    def __init__(self, n):
        self.n = n

    def __repr__(self):
        return f"{type(self).__name__}{self.n}"

    def __add__(self, other):
        return "A.add", self, other

    def __radd__(self, other):
        return "A.radd", self, other

    def __sub__(self, other):
        return NotImplemented

    def __lt__(self, other):
        return "A.lt", self, other

    def __gt__(self, other):
        return "A.gt", self, other

    def __eq__(self, other):
        return "A.eq", self, other


class Same(A):
    pass


class Over(A):
    def __radd__(self, other):
        return "Over.radd", self, other

    def __rsub__(self, other):
        return "Over.rsub", self, other

    def __gt__(self, other):
        return NotImplemented if self.n else "Over.gt"

    def __eq__(self, other):
        return NotImplemented


class Apart:
    def __repr__(self):
        return "Apart"

    def __radd__(self, other):
        return "Apart.radd", other

    def __gt__(self, other):
        return "Apart.gt", other


a, same, over, zero = A(1), Same(2), Over(3), Over(0)
for left in (a, same, over, zero):
    for right in (a, same, over, zero):
        print(left + right, left < right, left > right, left == right, left != right)
print(a + Apart(), a < Apart(), 1 + a, a - over, over + 1)
try:
    a - same
except TypeError as error:
    print(error)

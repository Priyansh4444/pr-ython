# Recursive functions that return a conditional expression, in every order the branch that
# fixes the return type can come.
def fib(n): return n if n < 2 else fib(n - 1) + fib(n - 2)


def down(n):
    return down(n - 1) + 1 if n > 0 else 0


def nested(n, k):
    return nested(n - 1, k) * 2 % 1009 if n > 5 else (nested(n - 1, k) + k if n > 0 else k)


def half(x):
    return x if x < 1.0 else half(x / 2)


def mixed(n):
    return n if n % 2 else n / 2


print(fib(22), [down(i) for i in range(0, 300, 50)], [nested(i, 3) for i in range(80)])
print([half(float(i)) for i in range(200)][-5:], [mixed(i) for i in range(200)][-5:])
try:
    down("x")
except TypeError as e:
    print(e)

"""How arrays and numbers are shown."""

import numpy as np


def show(value):
    print(repr(value))
    print(value)


for kind in (np.float32, np.float64):
    for power in range(-9, 18, 2):
        numbers = np.array([1.2345678 * 10.0**power, -3.0, 0.1 * power], dtype=kind)
        show(numbers)
        show(numbers[0])
        print(f"{numbers[0]:.3f} {numbers[0]:10.2e} {float(numbers[1])} %.2f %s" % (numbers[2], numbers[0]))
for kind in (np.bool_, np.int8, np.uint8, np.int64, np.uint64, np.float32):
    show(np.arange(6).reshape(2, 3).astype(kind))
    show(np.array([], dtype=kind))
show(np.arange(2000))
show(np.arange(3000).reshape(30, 100) / 7)
show(np.arange(27).reshape(3, 3, 3))
show(np.array([np.nan, np.inf, -np.inf, 1.5]))
show(np.array([np.nan, 1.0]))
show(np.array([1e-320, 1.0]))
show(np.array(5))
show([np.int64(3), np.float64(2.5), np.bool_(True)])
show(np.linspace(0, 1, 23))
show(np.array([123456789.125, 0.001]))
show(np.dtype("uint8"))
np.set_printoptions(precision=3, suppress=True)
show(np.array([1e-7, 123.456789, 2.5]))
np.set_printoptions(precision=17, suppress=False)
show(np.array([0.1, 1 / 3], dtype=np.float32))
show(np.array([0.1, 1e10 / 3]))
row = np.zeros(2)
print(type(row), type(row[0]), np.float32, [np.uint8, np.bool_], f"{np.ndarray}", type(row).__name__, np.bool_.__name__)
print(type(row) is np.ndarray, type(row[0]) == np.float64, np.bool_ is np.bool, np.dtype)

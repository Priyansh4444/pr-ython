"""Comparisons of arrays and their numbers where Python wants to know whether something is true."""

import numpy as np

numbers = np.array([3.5, -1.0, 0.25, 8.0])
count = 0
for number in numbers:
    if number > 0.3:
        count += 1
    while number > 4:
        number -= 1.5
        count += 10
print(count)

for one, other in [(numbers, 2), (numbers[:1], 3.5), (numbers[0], 3.5), (np.int64(4), 4.0), (np.zeros((0,)), 1)]:
    try:
        print("yes" if one == other else "no")
    except ValueError as problem:
        print(problem)
try:
    if numbers:
        print("true")
except ValueError as problem:
    print(problem)
print([number for number in numbers if 0 < number < 5], bool(np.array([[7]])), not np.float64(0), np.int64(3) in (1, 2, 3))
print({np.int64(3): "three"}[3], hash(np.float64(2.5)) == hash(2.5), isinstance(numbers[0], float), isinstance(np.int64(1), int))

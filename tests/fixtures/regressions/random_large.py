"""Random integers of more than 64 bits."""

import random

for seed in range(20):
    random.seed(seed)
    print(random.getrandbits(64), random.getrandbits(65), random.getrandbits(200), random.getrandbits(1000))
    print(random.randrange(1 << 70), random.randrange(-(1 << 80), 1 << 80), random.randrange(0, 1 << 90, 12345))
    print(random.randint(-(1 << 63), (1 << 63) - 1), random.randint(0, 1 << 64), random.randrange(1 << 62))
    print(random.randrange(1 << 80, 0, -(1 << 65)), random.randrange((1 << 63) - 1), random.random())

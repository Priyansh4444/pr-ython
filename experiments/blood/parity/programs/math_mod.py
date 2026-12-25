import math
from math import sqrt, pi
print(sqrt(16), pi, math.e, math.floor(2.7), math.ceil(2.1), math.floor(-2.5), math.trunc(-2.7), math.gcd(12, 18), math.lcm(4, 6), math.factorial(12))
print(math.sin(1), math.cos(1), math.tan(1), math.exp(1), math.log(10), math.log2(8), math.log10(1000), math.log(8, 2), math.atan2(1, 2), math.asin(0.5))
print(math.isqrt(99), math.comb(10, 3), math.degrees(1), math.radians(90), math.isnan(math.nan), math.isinf(math.inf), math.fabs(-2), math.copysign(3, -0.0), math.prod([1, 2, 3, 4]))
for f in (lambda: math.sqrt(-1), lambda: math.log(0), lambda: math.factorial(-1), lambda: math.sqrt("a"), lambda: math.exp(1000), lambda: math.floor(math.inf)):
    try: f()
    except Exception as e: print(type(e).__name__, e)

import sys
sys.path.insert(0, "stars")
from names import *
print(X, f(3), Y, K.z, js.dumps({"a": 1}), loopvar, pi, floor(2.5), lst("ab"))
from deep import *
print(X, deep, f(3))
from datetime import *
print(date(2020, 1, 2), timedelta(days=3), datetime(2020, 1, 1, tzinfo=UTC))
def g():
    return X, deep
print(g())
try: print(never)
except NameError as e: print(e)
try: print(_private)
except NameError as e: print(e)

# Imports of files next to the script and in a directory it adds to sys.path.
import os
import sys

import geometry
from geometry import Circle, ShapeError, squares as sq
import units as u

HERE = os.path.dirname(os.path.abspath(__file__))
if os.path.join(HERE, "extra") not in sys.path:
    sys.path.insert(0, os.path.join(HERE, "extra"))

import helper
from helper import Tool


def late():
    import units
    return units.FACTOR


print(Circle(2), round(Circle(2).area(), 6), sq(10), geometry.COUNT)
print(geometry.remember(2000), geometry.remember(2000), geometry.COUNT, u.total)
u.set_factor(7)
print(u.FACTOR, late(), u.scale(2), list(geometry.pairs(4)))
print(helper.lookup("bb"), helper.lookup("zz"), helper.HERE, Tool("x"), Tool.made, helper.Tool is Tool)
print(Circle, ShapeError, Tool, Circle.__module__, sq.__module__, late.__module__, geometry.__name__, u.__name__)
print(geometry.__doc__, helper.__doc__, u.__doc__, os.path.basename(u.__file__), geometry.math.floor(2.5))
print(str(u).replace(HERE, ""), geometry is sys and 1, geometry.units is u, hasattr(u, "scale"), hasattr(u, "nothing"), getattr(u, "x", 5))
for attempt in range(2):
    try:
        import broken
    except ZeroDivisionError as error:
        print("broken:", error)
try:
    geometry.fail(-1)
except ShapeError as error:
    print(type(error).__name__, error, isinstance(error, ValueError), repr(error))
try:
    u.nothing
except AttributeError as error:
    print(error)
try:
    from units import nothing
except ImportError as error:
    print(type(error).__name__)
total = 0
for i in range(3000):
    total += u.scale(i, 2)
print(total, __name__)

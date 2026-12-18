from ... import VERSION
from ...circle import Circle
from .. import numbers
from ..numbers import total as summed
from . import side


def all_of_it():
    return VERSION, Circle(3).radius, numbers.TWO, summed(1000), side.other(), __name__

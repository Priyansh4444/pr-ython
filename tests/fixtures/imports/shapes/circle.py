print("circle runs")
from . import area as early
from .tools.numbers import TWO

NAME = "circle" * TWO


class Circle:
    def __init__(self, radius):
        self.radius = radius


def module_of_area():
    return early.__name__

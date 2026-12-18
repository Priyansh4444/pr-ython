"""A package that imports some of its modules, one of which is named like a function in it."""
print("shapes runs as", __name__, __file__.split("/")[-2:])
from . import circle
from .area import area
from .tools import double, numbers as figures

VERSION = "1." + str(double(2))


def describe(shape):
    return f"{shape} {area(shape)} {circle.NAME} {figures.TWO}"

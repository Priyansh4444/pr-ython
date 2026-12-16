"""In a directory the program adds."""
import os
import units

HERE = os.path.basename(os.path.dirname(os.path.abspath(__file__)))


def lookup(key):
    return units.TABLE.get(key, HERE)


class Tool:
    """A tool."""

    made = []

    def __init__(self, name):
        self.name = name
        Tool.made.append(name)

    def __repr__(self):
        return f"{type(self).__module__}.{type(self).__qualname__}({self.name!r})"

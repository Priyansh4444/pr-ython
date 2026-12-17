"""Imports itself in a circle through second.py."""
import second

NAME = "first"


def both():
    return NAME + second.NAME

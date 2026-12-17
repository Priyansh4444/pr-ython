"""Warns from a module of its own, for warning_filters.py."""
import warnings

warnings.warn("at import", stacklevel=2)
warnings.warn("at import, here")


def old():
    warnings.warn("old is deprecated", DeprecationWarning, stacklevel=2)


def here():
    warnings.warn("here", DeprecationWarning)


def loud():
    warnings.warn("loud")

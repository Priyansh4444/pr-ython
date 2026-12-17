"""Tuples with named items that sys, os and shutil return."""

import os
import shutil
import sys


def attempt(label, function):
    try:
        print(label, repr(function()))
    except Exception as error:
        print(label, type(error).__name__, error)


info = sys.version_info
print(info >= (3, 8), info[0], info.major, info.minor, info[:2], info, len(info), tuple(info), type(info).__name__)
print("%d.%d" % info[:2], f"{info.major}.{info.minor}.{info.micro}", info.releaselevel, sys.hexversion, type(info))
attempt("version", lambda: getattr(info, "patch"))
attempt("set version", lambda: setattr(info, "major", 2))
size = os.terminal_size((80, 24))
print(size, size.columns, size.lines, os.terminal_size)
print(shutil.get_terminal_size(), shutil.get_terminal_size((7, 9)), isinstance(size, tuple))
attempt("terminal", lambda: os.terminal_size((1,)))
st = os.stat(__file__)
print(st.st_size == st[6], st[8] == int(st.st_mtime), st.st_mtime_ns // 10**9 == st[8], len(st), st.st_uid == os.lstat(__file__).st_uid)
print(st == os.stat(__file__), repr(st) == repr(os.stat(__file__)), type(st))
print([st.st_mode, st.st_ino, st.st_dev, st.st_nlink, st.st_mtime, st.st_ctime, st.st_blksize, st.st_blocks, st.st_rdev, st.st_ctime_ns])
print(os.uname(), os.uname().sysname, shutil.disk_usage("/").total, shutil.disk_usage("/")._fields)
print(isinstance(st, os.stat_result), isinstance(st, tuple), sorted([info, (3, 0)])[0], min(st[1:3]) == min(st.st_ino, st.st_dev))

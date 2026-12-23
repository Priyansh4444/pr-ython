# %% empty
pass
# %% print
print("hello")
# %% common_imports
import argparse, collections, csv, datetime, functools, hashlib, itertools, json, math, os, pathlib, re, subprocess, sys
print(len(sys.argv))
# %% rarer_imports
import concurrent.futures, contextlib, dataclasses, enum, logging, random, shutil, statistics, string, tempfile, textwrap, time, typing, uuid
print(string.digits)
# %% argparse
import argparse
parser = argparse.ArgumentParser(description="Reads files.")
parser.add_argument("paths", nargs="*")
parser.add_argument("--limit", type=int, default=10)
parser.add_argument("--verbose", "-v", action="store_true")
print(parser.parse_args(["a", "b", "--limit", "3", "-v"]))
# %% traceback
def outer(value):
    return inner(value)
def inner(value):
    return {}[value]
import sys, traceback
try:
    outer("missing")
except KeyError:
    print(len(traceback.format_exc()))

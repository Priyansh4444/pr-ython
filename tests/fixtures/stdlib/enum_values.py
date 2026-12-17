"""Enumerations whose members are numbers or strings too."""
import copy
import csv
import datetime
import json
import os
import re
import shlex
import subprocess
import sys
from collections import Counter, OrderedDict
from dataclasses import dataclass
from enum import Enum, IntEnum, IntFlag, StrEnum, auto
from pathlib import Path
from typing import NamedTuple, Optional


class Level(IntEnum):
    ZERO = 0
    LOW = 1
    MID = 5


class Kind(StrEnum):
    A = auto()
    Bee = auto()
    PAIR = "a,b"


class Mode(str, Enum):
    READ = "r"
    WRITE = "w"


class Shown(str, Enum):
    X = "ex"

    def __str__(self):
        return self.value


class Number(int, Enum):
    ONE = 1
    TWO = 2


class Share(float, Enum):
    HALF = 0.5
    ALL = 1.0


class Perm(IntFlag):
    R = 4
    W = 2
    X = 1


def attempt(function):
    try:
        print(function())
    except Exception as error:
        print(type(error).__name__, error, sep=": ")


words = ["q", "r", "s", "t", "u", "v", "w"]
print(Level.LOW, repr(Level.LOW), f"{Level.LOW}", f"{Level.MID:>5}", "%s %d" % (Level.MID, Level.MID), str(Level.LOW))
print("{:03d}".format(Level.LOW), f"{Level.MID:x}", Level(5), Level["LOW"], 5 in Level, 7 in Level, Level.MID.real)
print(Level.LOW < Level.MID, Level.LOW + 1, Level.LOW == 1, 5 == Level.MID, Level.MID - Level.LOW, -Level.LOW, Level.MID / 2)
print(max(Level), min(Level), sum(Level), sorted([Level.MID, Level.LOW, 3]), sorted(Level, reverse=True), 0 < Level.LOW < 2)
print(words[Level.LOW], "abc"[Level.LOW], words[Level.LOW :], words[: Level.MID], words[-Level.LOW], {1: "x"}[Level.LOW])
print({Level.LOW: "x"}[1], Level.LOW in {1}, 1 in [Level.LOW], int(Level.MID), float(Level.MID), bool(Level.ZERO))
print(list(range(Level.LOW, Level.MID)), "ab" * Level.MID, [0] * Level.LOW, hex(Level.MID), chr(Level.MID + 60))
print(divmod(Level.MID, 3), round(Level.MID), abs(Level.LOW), Level.ZERO or "zero", [x for x in Level if x])
print(type(Level.LOW + 0) is int, isinstance(Level.LOW, int), issubclass(Level, int), isinstance(Kind.A, (int, str)))
row = list(words)
row.insert(Level.LOW, "i")
row[Level.ZERO] = "z"
row[Level.LOW] *= Level.MID
del row[Level.MID]
print(row, row.pop(Level.LOW))

print(Kind.A, repr(Kind.Bee), Kind.A.upper(), Kind.A + "!", "<" + Kind.A, f"{Kind.Bee:>6}|", Kind.A == "a", "a" == Kind.A)
print(len(Kind.Bee), Kind.Bee[0], Kind.Bee[1:], list(Kind.PAIR), "e" in Kind.Bee, Kind.A in "abc", Kind.A in ["a"])
print(",".join(Kind), ",".join([Kind.A, "q"]), ",".join(k for k in Kind), "a-b".replace("-", Kind.A), "ab".startswith(Kind.A))
print({Kind.A: 1}["a"], {"a": 2}[Kind.A], {"a": 2}.get(Kind.A), Kind("bee"), sorted(Kind), Kind.PAIR.split(","), Kind.A < "b")
print(Mode.READ, repr(Mode.READ), f"{Mode.READ}", Mode.READ.value, Mode("w"), Mode.READ == "r", "%s" % Mode.READ, f"{Mode.READ:>12}")
print(Shown.X, f"{Shown.X}", str(Shown.X), repr(Shown.X), Shown.X + "z", "%s" % Shown.X, f"{Shown.X:>4}")
print(Number.ONE, f"{Number.ONE}", repr(Number.TWO), Number.ONE + Number.TWO, "%d" % Number.TWO, Number.ONE == 1, Number(2))
print(Share.HALF, Share.HALF + 1, Share.HALF == 0.5, {0.5: 1}[Share.HALF], Share(1), Share.HALF < 1, int(Share.ALL), max(Share))

print(json.dumps({"k": Kind.A, "l": Level.MID, Kind.PAIR: [Level.LOW, Mode.READ], Level.LOW: 2, "f": Share.HALF}))
print(json.dumps([Kind.A], indent=1), json.dumps({"z": 1, Kind.A: 2}, sort_keys=True), json.loads(json.dumps({Kind.A: 1})))
print(os.path.join(Kind.A, Mode.READ), Path("/t") / Kind.A, os.environ.get("NOT_SET_HERE", Kind.A), shlex.join([Kind.A, "b c"]))
print(re.split(",", Kind.PAIR), re.sub("a", Kind.Bee, "aa"), datetime.date(2020, Level.LOW, Level.MID), datetime.timedelta(Level.LOW))
print(subprocess.run(["/bin/echo", Kind.PAIR, Mode.READ], capture_output=True, text=True).stdout)
writer = csv.writer(sys.stdout)
writer.writerow([Kind.PAIR, Level.LOW, Mode.READ, Number.ONE])
print(copy.copy(Level.LOW) is Level.LOW, copy.deepcopy({Kind.A: [Mode.READ]}), [Level.LOW, 2] == [1, 2], (Kind.A,) < ("b",))
print({Level.LOW, 1}, {1, Level.LOW}, {Kind.A} == {"a"}, {Level.LOW: 2} == {1: 2}, {Level.MID, Level.LOW, 3}, {1, 2} & {Level.LOW})
print({1, 2} | {Level.MID}, {Level.LOW: 1, 1: 2}, len({Kind.A, "a", 1, Level.LOW, Share.ALL, 1.0}), Counter([Level.LOW, 1, Level.MID]))
print(Counter("aab")[Kind.A], OrderedDict([(Kind.A, 1)]), Counter({Kind.A: 2}).most_common(1), dict.fromkeys(Kind, 0))
table = {str(i): i for i in range(20)}
table[Mode.READ] = 1
table["r"] += 1
print(table["r"], table[Mode.READ], table.pop("r"), Mode.READ in table, {i: i * 2 for i in range(20)}[Level.MID])

print(Perm.R, repr(Perm.R | Perm.W), repr(Perm(8)), repr(Perm.R | 8), Perm.R | Perm.W == 6, Perm.R + 1, repr(~Perm.R), repr(Perm(0)))
print(list(Perm(7)), list(Perm), Perm.R & 4, repr(1 | Perm.R), Perm.R in Perm(5), f"{Perm.R | Perm.W}", repr(Perm(-1)), repr(Perm(15)))
print(Perm(7).name, len(Perm(7)), isinstance(Perm.R | Perm.X, int), hex(Perm.R), 4 & Perm.R, f"{Perm(3):b}", json.dumps(Perm(3)))


@dataclass(order=True)
class Job:
    kind: Kind = Kind.A
    level: Level = Level.LOW


class Pair(NamedTuple):
    kind: Kind = Kind.A
    mode: Optional[Mode] = None


print(Job(), Job() == Job("a", 1), sorted([Job(level=Level.MID), Job()]), Pair(), Pair() == ("a", None), Pair(Mode.READ).kind)
Made = IntEnum("Made", "ONE TWO")
Texts = StrEnum("Texts", "Foo Bar")
Typed = Enum("Typed", "a b", type=str)
print(Made.TWO + 1, list(Made), list(Texts), list(Typed), Typed.a == "1")


def total(level, count):
    result = 0
    for i in range(count):
        result += level * i if level > Level.LOW else level
        if i % Level.MID == Level.LOW:
            result ^= Level.MID
    return result


print(total(Level.MID, 5000), total(Level.LOW, 5000), total(2, 5000))
for function in [lambda: Level(7), lambda: Kind("x"), lambda: Kind["x"], lambda: words[Level.MID :][Level.MID], lambda: {}[Kind.A]]:
    attempt(function)


def count(number):
    found = 0
    for i in range(number):
        kind = Kind.A if i % 3 else Mode.READ
        if kind == "a":
            found += 1
        if kind is Mode.READ:
            found += 2
        if kind in ("a", "b"):
            found += 3
    return found


print(count(5000))

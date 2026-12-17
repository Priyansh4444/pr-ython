# argparse: what typical command lines give, and the messages for wrong ones.
import argparse
import sys
from pathlib import Path


def positive(text):
    value = int(text)
    if value <= 0:
        raise argparse.ArgumentTypeError(f"{value} is not positive")
    return value


def build():
    parser = argparse.ArgumentParser(
        prog="tool",
        description="Does a few things with a rather long description that has to be wrapped over more than one line of help.",
        epilog="See the manual.",
    )
    parser.add_argument("source", type=Path, help="where to read")
    parser.add_argument("targets", nargs="*", default=["here"], help="where to write (default: %(default)s)")
    parser.add_argument("-n", "--count", type=positive, default=3, metavar="N", help="how many")
    parser.add_argument("-v", "--verbose", action="count", default=0)
    parser.add_argument("--mode", choices=["fast", "slow", "odd one"], default="fast", help="one of %(choices)s")
    parser.add_argument("--size", nargs=2, type=float, metavar=("W", "H"))
    parser.add_argument("--tag", action="append", help="may be repeated")
    parser.add_argument("--dry-run", action="store_true", help="change nothing")
    parser.add_argument("--no-color", dest="color", action="store_false")
    parser.add_argument("--cache", action=argparse.BooleanOptionalAction, default=True)
    parser.add_argument("--level", nargs="?", const=5, type=int)
    parser.add_argument("--hidden", help=argparse.SUPPRESS)
    parser.add_argument("--version", action="version", version="%(prog)s 1.2")
    group = parser.add_argument_group("limits", "How far to go.")
    either = group.add_mutually_exclusive_group()
    either.add_argument("--min", type=int)
    either.add_argument("--max", type=int)
    return parser


def attempt(parser, line):
    try:
        args = parser.parse_args(line)
        print(line, "->", args)
        return args
    except SystemExit as stop:
        sys.stdout.flush()
        print(line, "exits", stop.code)
        return None


for line in (
    ["a"],
    ["a", "b", "c", "-n", "5", "-vvv"],
    ["a", "--mode", "slow", "--size", "1", "2.5", "--tag", "x", "--tag=y"],
    ["--dry-run", "--no-color", "a", "--no-cache", "--level"],
    ["a", "--level", "9", "--max", "4"],
    ["a", "--ver"],
    ["a", "--count=7", "--verb"],
    ["--", "-a", "--b"],
    [],
    ["a", "-n", "0"],
    ["a", "-n", "many"],
    ["a", "--mode", "fats"],
    ["a", "--min", "1", "--max", "2"],
    ["a", "--unknown", "x"],
    ["a", "--m", "1"],
    ["a", "--size", "1"],
    ["a", "--version"],
    ["--help"],
):
    attempt(build(), line)

args = attempt(build(), ["a", "--tag", "q"])
print(vars(args)["tag"], sorted(vars(args)), args.source.name, args == build().parse_args(["a", "--tag", "q"]), "tag" in args)
print(build().parse_known_args(["a", "--what", "-x", "1"]))
print(build().format_usage(), end="")

parser = argparse.ArgumentParser(prog="git", formatter_class=argparse.RawDescriptionHelpFormatter, description="line one\n  line two")
parser.add_argument("--root", default=".", help="the root")
commands = parser.add_subparsers(dest="command", required=True, title="commands", metavar="COMMAND")
clone = commands.add_parser("clone", help="copy a repository", aliases=["cl"])
clone.add_argument("url")
clone.add_argument("--depth", type=int, default=0)
clone.set_defaults(run=lambda args: print("cloning", args.url, args.depth, args.root))
status = commands.add_parser("status", help="show changes")
status.add_argument("-s", "--short", action="store_true")
status.set_defaults(run=lambda args: print("status", args.short))
for line in (["clone", "u", "--depth", "2"], ["--root", "r", "cl", "u"], ["status", "-s"], [], ["push"], ["clone"], ["-h"], ["clone", "-h"]):
    try:
        args = parser.parse_args(line)
        args.run(args)
    except SystemExit as stop:
        sys.stdout.flush()
        print(line, "exits", stop.code)

parser = argparse.ArgumentParser(prog="defaults", formatter_class=argparse.ArgumentDefaultsHelpFormatter, add_help=False, argument_default=argparse.SUPPRESS)
parser.add_argument("--alpha", type=float, default=0.5, help="first")
parser.add_argument("--beta", help="second")
parser.add_argument("rest", nargs=argparse.REMAINDER)
print(parser.format_help(), end="")
print(parser.parse_args(["--alpha", "2", "cmd", "--beta", "x"]))
parent = argparse.ArgumentParser(add_help=False)
parent.add_argument("--shared", default="s")
child = argparse.ArgumentParser(prog="child", parents=[parent], exit_on_error=False)
child.add_argument("value", type=int)
print(child.parse_args(["4"]), child.get_default("shared"))
try:
    child.parse_args(["four"])
except argparse.ArgumentError as error:
    print(type(error).__name__, error)
print(argparse.Namespace(a=1, b="x"), argparse.Namespace(a=1) == argparse.Namespace(a=1))
try:
    parser.error("custom message")
except SystemExit as stop:
    print(stop.code)

"""Functions of the library get their bodies on the first call, wherever that is."""

import argparse
import textwrap

print(argparse.ArgumentParser.parse_args.__module__, argparse.ArgumentParser.parse_args.__name__)


def total(n):
    count = 0
    for i in range(n):
        count += i % 7
        if i == n - 5:
            count += len(textwrap.indent("a\nb\n\nc", "> "))
        if i == n - 3:
            count += len(textwrap.shorten("some longer text to cut", 12))
    return count


print(total(5000), total(20))


def wide(text):
    if text == "boom":
        raise RuntimeError("from a type function")
    return int(text) * 2


def build(**options):
    parser = argparse.ArgumentParser(prog="tool", **options)
    parser.add_argument("--wide", type=wide, default=1, help="twice (default: %(default)s)")
    parser.add_argument("--name", action="append", metavar="N")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("-v", action="count", default=0)
    group.add_argument("-q", action="store_const", const=-1)
    parser.add_argument("rest", nargs="*")
    return parser


print(build().parse_args(["--wide", "4", "--name", "a", "--name=b", "-vv", "x", "y"]))
try:
    build().parse_args(["--wide", "boom"])
except RuntimeError as error:
    print(type(error).__name__, error)

for options in ({"formatter_class": argparse.ArgumentDefaultsHelpFormatter}, {"description": "d " * 60, "epilog": "end"}):
    build(**options).print_help()
try:
    build(exit_on_error=False).parse_args(["--wide", "no"])
except argparse.ArgumentError as error:
    print(error)
print(argparse.Namespace(a=1) == argparse.Namespace(a=1), argparse.Namespace(b="x"))


class Commas(argparse.Action):
    def __call__(self, parser, namespace, values, option=None):
        setattr(namespace, self.dest, values.split(","))


sub = argparse.ArgumentParser(prog="multi")
commands = sub.add_subparsers(dest="command", required=True)
one = commands.add_parser("one", help="first")
one.add_argument("--list", action=Commas)
one.set_defaults(run=total)
options = sub.parse_args(["one", "--list", "a,b"])
print(options.command, options.list, options.run(10))
wrapper = textwrap.TextWrapper(width=20, initial_indent="* ", subsequent_indent="  ")
print(wrapper.fill("the quick brown fox jumps over the lazy dog"))

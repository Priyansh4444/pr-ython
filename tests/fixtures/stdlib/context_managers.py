"""What the managers of contextlib do with the block, its exceptions and the streams."""
import contextlib
import io
import os
import subprocess
import sys
import warnings
from contextlib import contextmanager, suppress, closing, nullcontext, redirect_stdout, redirect_stderr

log = []

@contextmanager
def tag(name, fail=None):
    log.append("enter " + name)
    try:
        yield name.upper()
    except KeyError as error:
        log.append("caught " + repr(error))
    finally:
        log.append("exit " + name)
    if fail:
        raise fail

with tag("a") as value:
    print(value)
print(log)
with tag("b"):
    raise KeyError("k")
print(log)
try:
    with tag("c"):
        raise ValueError("v")
except ValueError as error:
    print("outer", repr(error), error.__context__)
print(log)
try:
    with tag("d", fail=OSError("after")):
        pass
except OSError as error:
    print("after", error, error.__context__)
try:
    with tag("e", fail=OSError("after")):
        raise KeyError("x")
except OSError as error:
    print("after2", error, repr(error.__context__))

@contextmanager
def no_yield():
    if False:
        yield
try:
    with no_yield():
        pass
except RuntimeError as error:
    print(error, error.__cause__)

@contextmanager
def twice():
    yield 1
    yield 2
try:
    with twice() as one:
        print(one)
except RuntimeError as error:
    print(error)
@contextmanager
def again():
    try:
        yield 1
    except ValueError:
        yield 2
try:
    with again() as one:
        raise ValueError("inner")
except RuntimeError as error:
    print(error, repr(error.__context__))

@contextmanager
def swallow():
    try:
        yield
    except Exception:
        pass
with swallow():
    raise StopIteration("s")
print("swallowed")

@contextmanager
def passes():
    yield
try:
    with passes():
        raise StopIteration("s2")
except StopIteration as error:
    print("stop", error)
def gen_in_function():
    with passes():
        return 5
print(gen_in_function())
for i in range(3):
    with passes():
        if i == 1:
            continue
        print("loop", i)
        if i == 2:
            break

class Holder:
    def __init__(self):
        self.events = []
    @contextmanager
    def session(self, name):
        self.events.append(name)
        yield self
        self.events.append("/" + name)

h = Holder()
with h.session("x") as same:
    print(same is h)
print(h.events, tag.__name__, tag.__wrapped__.__name__, callable(tag), callable(tag("z")))
print(Holder.session.__name__)

with suppress(KeyError, IndexError):
    {}["a"]
print("ok1")
with suppress((ZeroDivisionError,)):
    1 / 0
try:
    with suppress(KeyError):
        [][1]
except IndexError as error:
    print("not suppressed", error)
with suppress():
    pass
class Thing:
    def close(self):
        print("closed")
with closing(Thing()) as thing:
    print(type(thing).__name__)
try:
    with closing(Thing()):
        raise ValueError("x")
except ValueError:
    print("closed then raised")
with nullcontext(5) as five:
    print(five)
with nullcontext() as none:
    print(none)
buffer = io.StringIO()
with redirect_stdout(buffer) as target:
    print("captured", 1, 2, sep="-")
    print(target is buffer, sys.stdout is buffer)
    sys.stdout.write("direct\n")
print(repr(buffer.getvalue()))
errors = io.StringIO()
with redirect_stderr(errors):
    print("to err", file=sys.stderr)
print(repr(errors.getvalue()))
with redirect_stdout(sys.stderr):
    print("this goes to stderr")
r = redirect_stdout(io.StringIO())
with r:
    with r:
        print("nested")
print(sys.stdout)
start = os.getcwd()
with contextlib.chdir("/"):
    print(os.getcwd())
print(os.getcwd() == start)
with tag("f") as f, tag("g") as g:
    print(f, g)
print(log[-4:])


@contextmanager
def hot(counter):
    counter[0] += 1
    yield counter[0]


counter = [0]
total = 0
for i in range(3000):
    with hot(counter) as n, suppress(ZeroDivisionError):
        total += n // (i % 7)
print(total, counter)
with redirect_stderr(io.StringIO()) as caught:
    warnings.warn("to the redirected stream")
print(caught.getvalue().split(": ", 1)[1])
with redirect_stdout(io.StringIO()) as first, redirect_stdout(io.StringIO()) as second:
    print("inner")
print(repr(first.getvalue()), repr(second.getvalue()))


class Sub(Holder):
    @contextmanager
    def session(self, name):
        with super().session(name + "!") as same:
            yield same.events
    @classmethod
    @contextmanager
    def of_class(cls):
        yield cls.__name__
    @staticmethod
    @contextmanager
    def of_none(value):
        yield value


with Sub().session("sub") as events, Sub.of_class() as name, Sub.of_none(4) as four:
    print(events, name, four)
print(events)
print("before the child")
with redirect_stdout(io.StringIO()):
    print("flushes the target alone", flush=True)
subprocess.run(["/bin/echo", "child"])

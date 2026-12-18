"""What records tell of their callers, in and through all kinds of functions."""
import contextlib
import functools
import io
import logging
import subprocess
import sys
from dataclasses import dataclass
from enum import IntEnum

class Level(IntEnum):
    LOW = 10
    HIGH = 40

err = io.StringIO()
with contextlib.redirect_stderr(err):
    logging.basicConfig(format="%(levelname).1s %(message)s")
    logging.getLogger("a").warning("redirected")
logging.getLogger("a").warning("still there")
print(repr(err.getvalue()))
logging.basicConfig(force=True, stream=sys.stdout, level=logging.DEBUG, format="$levelname ${name}: $message $funcName", style="$")
log: logging.Logger = logging.getLogger(__name__)
log.info("member %s %d %r", Level.LOW, Level.HIGH, Level.LOW)
log.info(Level.LOW); log.info("%s", Level.HIGH)

@functools.lru_cache
def cached(x):
    log.debug("cached %s", x)
    return x
cached(1); cached(1)

@functools.wraps(cached)
def wrapped():
    log.debug("wrapped")
wrapped()

def deco(f):
    @functools.wraps(f)
    def wrapper(*a, **k):
        log.info("calling %s", f.__name__)
        return f(*a, **k)
    return wrapper
@deco
def target(n: int, logger: logging.Logger = log) -> None:
    logger.info("target %d", n)
target(3)

@dataclass
class Box:
    n: int
    log: logging.Logger = logging.getLogger("box")
    @property
    def size(self):
        self.log.info("size")
        return self.n
    @staticmethod
    def st(): log.info("static")
    @classmethod
    def cm(cls): log.info("cm %s", cls.__name__)
    def __eq__(self, other):
        log.info("eq")
        return True
    def __repr__(self):
        log.info("repr called")
        return "Box"
b = Box(1); b.size; b.st(); b.cm(); b == 1
log.info("box %s", b)
print(sorted([3, 1, 2], key=lambda n: log.debug("key %d", n) or n))
list(map(log.info, ["a", "b"]))
for f in (log.debug, logging.info, log.error): f("via %s", "variable")
report = log.warning; report("bound")
subprocess.run(["/bin/echo", "child"])
log.info("after child")
print({log: 1}[log], log == logging.getLogger("__main__"), bool(log))
try:
    1 / 0
except ZeroDivisionError as e:
    log.error("failed: %s", e)
    log.error("failed: %r", e, exc_info=False)
class Holder:
    logger = logging.getLogger("holder")
    def __init__(self): self.logger.info("made"); self._log = self.logger.getChild("x"); self._log.info("child")
Holder()
log.info("tuple %s", (1, 2)); log.info("two %s %s", *(1, 2)); log.info("dict %s", {})
log.info("pct %d%%", 5); log.info("%s", None); log.info("é ü %s", "ß"); log.info("a\nb")
log.info(f"{1 + 1}" "x"); log.info("" ); log.info([1, "a"]); log.info(("t",))
print(logging.getLevelName(10), log.isEnabledFor(logging.DEBUG))
def deep(n):
    if n: return deep(n - 1)
    log.warning("deep", stacklevel=3)
deep(5)
print("loop")
for i in range(3000):
    if i % 1000 == 0: log.info("i=%d", i)

@contextlib.contextmanager
def span(name):
    log.info("enter %s", name)
    try:
        yield
    finally:
        log.info("leave %s", name)
with span("block"):
    log.info("body")
with contextlib.nullcontext(Level.LOW) as level:
    print(repr(level))

"""Loggers, levels, handlers, formatters and files of `logging`."""
import io
import logging
import os
import sys
import tempfile
from logging import INFO, Formatter, StreamHandler, getLogger
from pathlib import Path

def tell(f, *a, **k):
    try:
        print(f(*a, **k))
    except Exception as e:
        print(type(e).__name__, e)

logging.info("dropped")
logging.warning("first %s %d", "x", 3)
logging.basicConfig(level=logging.DEBUG)
logging.info("still dropped")
root = logging.getLogger()
print(root, root.handlers, root.level, getLogger("root") is root, getLogger("") is root, logging.root is root)
out = io.StringIO()
logging.basicConfig(force=True, stream=out, level="INFO", format="%(levelname)-8s|%(name)s|%(funcName)s:%(lineno)d|%(module)s|%(filename)s|%(message)s")
logging.info("at module level")
log = logging.getLogger("app.db")
def work():
    log.info("in a function %(a)s", {"a": 1})
    (lambda: log.warning("in a lambda"))()
    [log.error("in a comprehension") for _ in range(2)]
    log.critical(
        "over lines %s",
        "here",
    )
    x = [1,
         log.info("inner line")]
class K:
    def method(self):
        log.info("in a method")
        def inner():
            log.log(25, "level 25")
        inner()
    log.info("in a class body")
def outer_frame():
    def helper():
        log.info("stack", stacklevel=2)
        log.info("stack", stacklevel=3)
        log.info("stack", stacklevel=50)
    helper()
def gen():
    log.info("in a generator")
    yield 1
work(); K().method(); outer_frame(); list(gen())
log.debug("no")
log.info(42); log.info(None); log.info(ValueError("an error")); log.info("100%"); log.info("{}")
log.info("%s", "a", extra={"user": "me"})
log.info("%s %s", ("t", 1), [1])
log.info("%(x)s", {"x": 2}); log.info("%s", {"x": 2}); log.fatal("fatal")
print(out.getvalue())
print(log, log.parent, log.name, log.level, log.getEffectiveLevel(), log.isEnabledFor(10), log.hasHandlers(), log.propagate, log.disabled)
app = logging.getLogger("app")
print(log.parent is app, app.parent is root, app.getChild("db") is log, root.getChild("app") is app, root.parent)
app.setLevel(logging.ERROR)
print(log.getEffectiveLevel(), log.isEnabledFor(30), repr(log))
app.setLevel("DEBUG"); print(log)
buf = io.StringIO()
h = logging.StreamHandler(buf)
h.setLevel(logging.WARNING)
print(h, h.level, h.formatter, h.stream is buf)
h.setFormatter(logging.Formatter("{levelname:>9} [{name}] {message} {levelno:05d}", style="{"))
app.addHandler(h); app.addHandler(h)
app.propagate = False
log.info("below"); log.warning("above"); log.error("e")
h.terminator = "<end>\n"; log.warning("terminated")
print(buf.getvalue(), len(app.handlers), app.handlers == [h])
app.removeHandler(h); app.removeHandler(h)
app.handlers = []
log.warning("last resort"); log.info("not shown")
app.addHandler(logging.NullHandler()); log.warning("null")
print(app.handlers)
app.handlers.clear(); app.propagate = True
log.disabled = True; log.critical("disabled"); log.disabled = False
logging.disable(logging.ERROR); log.error("no"); log.critical("yes"); logging.disable(logging.NOTSET)
print(out.getvalue().splitlines()[-1])
for level in (10, 20, 25, "INFO", "WARN", "FATAL", "nope", 0, -5):
    print(logging.getLevelName(level), end=" ")
print()
logging.addLevelName(25, "NOTICE"); logging.addLevelName(20, "info")
print(logging.getLevelName(25), logging.getLevelName("NOTICE"), logging.getLevelName(20), logging.getLevelName("INFO"))
log.log(25, "notice"); log.info("renamed")
logging.addLevelName(20, "INFO")
print("\n".join(out.getvalue().splitlines()[-2:]))
tell(log.setLevel, "LOUD"); tell(log.setLevel, "info"); tell(log.log, "x", "y")
tell(log.info, "m", extra={"message": 1}); tell(log.info, "m", extra={"name": 1})
tell(logging.basicConfig, force=True, stream=out, filename="x"); tell(logging.basicConfig, handlers=[h], stream=out)
tell(logging.basicConfig, stream=out, colour=1); print(len(root.handlers), root.level)
with tempfile.TemporaryDirectory() as d:
    path = Path(d) / "a.log"
    fh = logging.FileHandler(path, mode="w", encoding="utf-8")
    print(fh.baseFilename == str(path), repr(fh) == f"<FileHandler {path} (NOTSET)>", path.exists())
    fh.setFormatter(Formatter("%(asctime)s %(message)s", "%d"))
    logging.basicConfig(force=True, handlers=[fh, StreamHandler(sys.stdout)], format="%(name)s é %(message)s", level=INFO)
    log.setLevel(0)
    log.info("to both é")
    text = path.read_text(encoding="utf-8")
    print(len(text), text[3:], end="")
    fh.close(); log.info("after close"); print(len(path.read_text(encoding="utf-8")))
    lazy = logging.FileHandler(str(path) + "2", delay=True)
    print(os.path.exists(str(path) + "2")); root.addHandler(lazy); log.info("lazy")
    print(open(str(path) + "2").read()); lazy.close(); log.info("again"); print(Path(str(path) + "2").read_text())
    logging.basicConfig(force=True, filename=path, filemode="a", format="%(asctime)s", level=INFO)
    log.info("x"); logging.shutdown(); log.info("y")
    lines = path.read_text().splitlines()
    print([len(line) for line in lines], lines[-1][4], lines[-1][10], lines[-1][19])
logging.basicConfig(force=True, stream=sys.stdout, format="%(threadName)s %(processName)s %(taskName)s %(args)s %(msg)s %(exc_info)s", level=logging.INFO)
logging.info("a %s", 1)
print("between"); logging.error("stdout order")

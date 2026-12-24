"""Runs programs as `python3` would, each in a fork of this process, which saves the start of an
interpreter. A request is its length on a line, then fields that end in NUL: the directory for the
standard streams, a file for stdout or nothing, the working directory, the number of changes to the
environment, the changes, and the arguments. The answer is the wait status in four bytes."""

import argparse, atexit, collections, contextlib, csv, dataclasses, datetime, enum, functools, gc, io, itertools  # noqa: F401, E401
import json, linecache, math, os, pathlib, random, re, resource, shutil, string, subprocess  # noqa: F401, E401
import sys, tempfile, textwrap, threading, time, traceback, types, typing  # noqa: F401, E401


def serve():
    """Answers requests. In each child, returns the request."""
    requests, answers = os.fdopen(os.dup(0), "rb"), os.fdopen(os.dup(1), "wb", 0)
    while size := requests.readline():
        request = [os.fsdecode(field) for field in requests.read(int(size)).split(b"\0")[:-1]]
        child = os.fork()
        if not child:
            return request
        answers.write(os.waitpid(child, 0)[1].to_bytes(4, "little"))
    os._exit(0)


def prepare(streams, stdout, directory, count, *rest):
    """Makes this process look like a new one, and compiles its program."""
    changes, sys.argv = rest[: int(count)], list(rest[int(count) :])
    os.environ.update(change.split("=", 1) for change in changes)
    write = os.O_WRONLY | os.O_CREAT | os.O_TRUNC
    for fd, path, flags in (
        (0, f"{streams}/in", os.O_RDONLY),
        (1, stdout or f"{streams}/out", write),
        (2, f"{streams}/err", write),
    ):
        opened = os.open(path, flags)
        os.dup2(opened, fd)
        os.close(opened)
    os.chdir(directory)
    if sys.platform != "darwin":
        resource.setrlimit(resource.RLIMIT_AS, (2 << 30, 2 << 30))
    main = sys.modules["__main__"] = types.ModuleType("__main__")
    main.__builtins__ = sys.modules["builtins"]
    name, sys.path[0] = sys.argv[0], ""
    if name == "-c":
        name, source = "<string>", sys.argv.pop(1)
    elif name == "-":
        name, source = "<stdin>", sys.stdin.buffer.read()
    else:
        name = main.__file__ = os.path.abspath(name)
        sys.path[0] = os.path.dirname(name)
        source = pathlib.Path(name).read_bytes()
    code = compile(source, name, "exec", dont_inherit=True)
    if name == "<string>":
        linecache._register_code(code, source, name)
    return code, main.__dict__


def leave(status):
    """What the end of an interpreter shows, without taking all of its modules apart."""
    threading._shutdown()
    atexit._run_exitfuncs()
    vars(sys.modules["__main__"]).clear()
    gc.collect()
    try:
        sys.stdout.flush()
        sys.stderr.flush()
    except (OSError, ValueError):
        sys.exit(status)
    os._exit(status)


def rehearse():
    """Shows errors to nobody, so that what tracebacks import is there before the first fork."""
    code = compile("len(\nnowhere.real)", "<string>", "exec")
    linecache._register_code(code, "len(\nnowhere.real)", "<string>")
    with contextlib.redirect_stderr(io.StringIO()):
        try:
            exec(code, {})
        except NameError as error:
            sys.excepthook(NameError, error, error.__traceback__)
    linecache.clearcache()


rehearse()
gc.collect()
gc.freeze()
sys.argv = serve()
status = 0
try:
    exec(*prepare(*sys.argv))
except SystemExit as error:
    if error.code is not None and type(error.code) is not int:
        raise
    status = (error.code or 0) & 255
except BaseException as error:
    # Without the frames of this file: that of the program is the first one below, if it ran at all.
    trace = error.__traceback__.tb_next
    while trace and trace.tb_frame.f_code.co_filename == __file__:
        trace = trace.tb_next
    sys.excepthook(type(error), error.with_traceback(trace), trace)
    status = 1
leave(status)

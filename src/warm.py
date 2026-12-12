# Runs inside CPython as `sitecustomize`, before the interpreter starts its program: see warm.rs.
# It makes the imports a script starts with, then waits. For each script with the same imports
# it forks a copy, gives it that script's streams, directory, arguments and environment, and
# lets it go on with CPython's own startup, as if the interpreter had just been started.
import sys

BOOT = __file__.rpartition("/")[0]


def prepare():
    """Undo what starting this process changed, then import. Returns what a copy depends on:
    names another file could take over, names nothing provides, and the files that were read."""
    import os

    base = os.environ.pop("PR_YTHON_WARM_BASE")
    del os.environ["PYTHONPATH"]
    sys.path.remove(BOOT)
    sys.path_importer_cache.pop(BOOT, None)
    with open(base + ".imports", encoding="utf-8") as file:
        imports = file.read()
    before = set(sys.modules)
    absent = set()

    class Absent:
        """Last in line, so it sees the modules nothing provides."""

        @staticmethod
        def find_spec(name, path=None, target=None):
            absent.add(name.partition(".")[0])

    sys.meta_path.append(Absent)
    try:
        exec(compile(imports, "<imports>", "exec"), {"__name__": "__main__"})
    finally:
        sys.meta_path.remove(Absent)
    sys.stdout.flush()
    sys.stderr.flush()
    if os.fstat(1).st_size or os.fstat(2).st_size:
        raise SystemExit("the imports printed something, which every script must show")

    loaded = set(sys.modules) - before - {"sitecustomize"}
    names = {name.partition(".")[0] for name in loaded | absent} - set(sys.builtin_module_names)
    files = {getattr(sys.modules[name], "__file__", None) for name in loaded}
    files.update(entry for entry in sys.path if entry)
    files.update(f"{entry}/{name}" for entry in sys.path if os.path.isdir(entry) for name in os.listdir(entry) if name.endswith(".pth"))
    files.add("/etc/localtime")
    if "matplotlib" in sys.modules:
        mpl = sys.modules["matplotlib"]
        config, cache = mpl.get_configdir(), mpl.get_cachedir()
        files.update((config, config + "/matplotlibrc", config + "/stylelib", mpl.matplotlib_fname()))
        files.update(f"{cache}/{name}" for name in os.listdir(cache) if name.startswith("fontlist"))
    files.discard(None)
    return base, names, absent, {path: stamp(path) for path in files}


def stamp(path):
    import os

    try:
        found = os.stat(path)
    except OSError:
        return None
    return found.st_mtime_ns, found.st_size, found.st_ino


def shadowed(folder, names, absent):
    """Whether an import would find a file in `folder`, which comes first on a script's path."""
    import os
    from importlib.machinery import all_suffixes

    endings = tuple(all_suffixes())
    for entry in os.listdir(folder):
        name, dot, _ = entry.partition(".")
        if name not in names:
            continue
        package = not dot and os.path.isdir(f"{folder}/{entry}")
        if package and (name in absent or any(os.path.exists(f"{folder}/{entry}/__init__{end}") for end in endings)):
            return True
        if entry.endswith(endings):
            return True
    return False


def call(name, *words):
    """Calls the C function `name`, which takes and returns machine words."""
    # Not the ctypes package, which a script may go on to import itself.
    import _ctypes

    word = type(_ctypes._SimpleCData)("word", (_ctypes._SimpleCData,), {"_type_": "P"})
    flags = {"_flags_": _ctypes.FUNCFLAG_CDECL | _ctypes.FUNCFLAG_PYTHONAPI, "_restype_": word}
    function = type(_ctypes.CFuncPtr)("function", (_ctypes.CFuncPtr,), flags)
    return function(_ctypes.dlsym(_ctypes.dlopen(None, 0), name))(*map(word, words)) or 0


def memory(address, content):
    """Reads `content` bytes of this process's memory, or writes them if it is a string."""
    import os

    file = os.open("/proc/self/mem", os.O_RDWR)
    try:
        return os.pread(file, content, address) if isinstance(content, int) else os.pwrite(file, content, address)
    except (OSError, OverflowError):
        return b""  # nothing is mapped there
    finally:
        os.close(file)


def wide(text):
    """`text` as the C string of wide characters that CPython keeps."""
    return (text + "\0").encode("utf-32-le", "surrogatepass")


def startup_slots(mark):
    """Where CPython's startup configuration keeps the program `-c mark`: the addresses of the
    pointers to its text, to a script's path, and to the text of the first argument."""
    if not (3, 11) <= sys.version_info < (3, 16):
        raise SystemExit("this CPython may keep its program somewhere else")

    def word(address):
        return int.from_bytes(memory(address, 8), "little")

    def points_to(address, text):
        return memory(address, len(wide(text))) == wide(text)

    config = call("_Py_GetConfig")
    words = range(config, config + 128 * 8, 8)
    # PyConfig holds `wchar_t *run_command, *run_module, *run_filename` in a row, and argv as
    # a length and an array of pointers.
    command = [at for at in words if points_to(word(at), mark + "\n")]
    argument = [word(at + 8) for at in words if word(at) == 1 and points_to(word(word(at + 8)), "-c")]
    if len(command) != 1 or len(argument) != 1 or word(command[0] + 8) or word(command[0] + 16):
        raise SystemExit("this CPython keeps its program somewhere else")
    return command[0], command[0] + 16, argument[0]


def identity(pid):
    """What must be the same for `pid` to run code in this process and the reverse. A process
    confined by seccomp or Landlock has one of the first two set, and is never served."""
    import os

    root = f"/proc/{pid}/"
    with open(root + "status") as file:
        status = dict(line.rstrip("\n").split(":\t", 1) for line in file if ":\t" in line)
    if status["NoNewPrivs"] != "0" or status["Seccomp"] != "0" or int(status["SigBlk"], 16):
        raise PermissionError("confined, or with blocked signals")
    # The launcher ignores SIGPIPE itself, and CPython SIGXFSZ too.
    if int(status["SigIgn"], 16) & ~(1 << 12 | (1 << 24 if pid == "self" else 0)):
        raise PermissionError("with ignored signals")
    same = [status[key] for key in ("Uid", "Gid", "Groups", "CapInh", "CapPrm", "CapEff", "CapBnd", "CapAmb")]
    same += [os.readlink(root + "ns/" + name) for name in sorted(os.listdir(root + "ns"))]
    same += [os.readlink(root + "root")]
    for name in ("cgroup", "limits", "oom_score_adj"):
        with open(root + name) as file:
            same.append(file.read())
    try:
        with open(root + "attr/current") as file:
            same.append(file.read())
    except OSError:
        pass  # no security module
    with open(root + "stat") as file:
        values = file.read().rpartition(")")[2].split()
    same.append(values[15:17] + values[37:39])  # priority, nice and scheduling policy
    return same, (int(status["Umask"], 8), os.sched_getaffinity(int(pid) if pid != "self" else 0))


def receive(connection):
    """One request: its arguments and environment, with three streams and a directory."""
    import array

    import _socket

    fds = array.array("i")
    data, ancillary, _, _ = connection.recvmsg(1 << 16, _socket.CMSG_SPACE(4 * fds.itemsize))
    for level, kind, content in ancillary:
        if level == _socket.SOL_SOCKET and kind == _socket.SCM_RIGHTS:
            fds.frombytes(content[: len(content) // 4 * 4])
    size = int.from_bytes(data[:8], "little")
    parts = [data[8:]]
    size -= len(parts[0])
    while size > 0 and (part := connection.recv(min(size, 1 << 20))):
        parts.append(part)
        size -= len(part)
    fields = b"".join(parts).split(b"\0")
    arguments = int(fields[0])
    return list(fds), fields[1 : 1 + arguments], fields[1 + arguments :]


def stream(old, fd, name, mode):
    """A standard stream as CPython creates it at startup."""
    import io

    buffer = io.open(fd, mode + "b", -1, closefd=False)
    raw = buffer.raw
    raw.name = name
    line = raw.isatty() or fd == 2
    new = io.TextIOWrapper(buffer, encoding=old.encoding, errors=old.errors, newline="\n", line_buffering=line)
    new.mode = mode
    return new


def become(fds, arguments, environment, umask, processors, slots):
    """Turns a fresh copy of this process into an interpreter started for the request."""
    import os
    import posix

    os.setpgid(0, 0)
    for target, fd in enumerate(fds[:3]):
        os.dup2(fd, target)
    os.fchdir(fds[3])
    for fd in fds:
        os.close(fd)
    os.umask(umask)
    os.sched_setaffinity(0, processors)
    variables = posix.environ  # what os.environ reads
    locale = variables.get(b"LC_CTYPE")
    variables.clear()
    call("clearenv")
    for item in environment:
        name, _, value = item.partition(b"=")
        variables[name] = value
        os.putenv(name, value)
    if locale is not None and b"LC_CTYPE" not in variables:
        os.environb[b"LC_CTYPE"] = locale  # which CPython sets at startup in the C locale
    for name, fd, mode in (("stdin", 0, "r"), ("stdout", 1, "w"), ("stderr", 2, "w")):
        new = stream(getattr(sys, name), fd, f"<{name}>", mode)
        setattr(sys, name, new)
        setattr(sys, f"__{name}__", new)

    arguments = [os.fsdecode(argument) for argument in arguments]
    sys.orig_argv[1:] = arguments
    command = arguments[:1] == ["-c"]
    sys.argv[:] = ["-c", *arguments[2:]] if command else arguments or [""]
    text = arguments[1] + "\n" if command else None
    path = None if command or arguments[:1] in ([], ["-"]) else os.path.join(os.getcwd(), arguments[0])
    for slot, value in zip(slots, (text, path, sys.argv[0])):
        at = 0
        if value is not None:
            at = call("PyMem_RawMalloc", len(wide(value)))
            memory(at, wide(value))
        memory(slot, at.to_bytes(8, "little"))
    rename(environment)
    if "numpy" in sys.modules and "numpy.random" in sys.modules:
        sys.modules["numpy.random"].seed()  # seeded once, when it was imported
    if "logging" in sys.modules:
        import time

        sys.modules["logging"]._startTime = time.time_ns()


def rename(environment):
    """Shows this process's arguments and environment to `ps` and `pkill` as its own."""
    import os

    with open("/proc/self/stat") as file:
        fields = [int(value) for value in file.read().rpartition(")")[2].split()[1:]]
    # The kernel's struct prctl_mm_map: code, data, heap and stack stay where they are.
    layout = [*fields[22:24], *fields[41:44], call("sbrk", 0), fields[24]]
    for items in map(os.fsencode, sys.orig_argv), environment:
        block = b"\0".join([*items, b""])
        start = call("malloc", len(block) + 1)
        memory(start, block)
        layout += start, start + len(block)
    request = b"".join(value.to_bytes(8, "little") for value in [*layout, 0, 0xFFFFFFFF << 32])
    at = call("malloc", len(request))
    memory(at, request)
    call("prctl", 35, 14, at, len(request), 0)


def forget(modules, importers):
    """Leaves only what the imports loaded, and a `__main__` as new as a starting CPython's."""
    for known, kept in (sys.modules, modules), (sys.path_importer_cache, importers):
        for name in set(known) - kept:
            del known[name]
    # Not one of the frozen objects, so that at exit the collector finds the script's own
    # objects while the modules they use still work.
    main = type(sys)("__main__")
    main.__dict__.update(sys.modules["__main__"].__dict__)
    sys.modules["__main__"] = main


def serve(allowed, chosen, base, names, absent, files):
    """Waits for scripts. Returns only in a copy made to run one."""
    ours = set(sys.modules), set(sys.path_importer_cache)
    import gc
    import io  # noqa: F401 (for the copies)
    import os
    import select
    import signal
    import time
    import warnings

    import _socket

    slots = startup_slots(sys.orig_argv[2])
    listener = _socket.socket(_socket.AF_UNIX, _socket.SOCK_STREAM)
    path = f"{base}.{os.getpid()}"
    listener.bind(path)
    listener.listen(64)
    os.unlink(base + ".imports")
    os.unlink(base + ".out")
    os.rename(path, base + ".sock")
    inode = os.stat(base + ".sock").st_ino
    poll = select.poll()
    poll.register(listener.fileno(), select.POLLIN)
    running = {}  # connection's descriptor -> (connection, child, its pidfd)
    children = {}  # pidfd -> connection's descriptor
    used = time.monotonic()
    gc.collect()
    gc.freeze()
    while True:
        ready = poll.poll(15000)
        if not ready and not running:
            try:
                replaced = os.stat(base + ".sock").st_ino != inode
            except OSError:
                replaced = True
            if replaced or time.monotonic() - used > 300:
                if not replaced:
                    os.unlink(base + ".sock")
                os._exit(0)
        # New connections last: one could get the number of a descriptor closed in this round.
        for fd, _ in sorted(ready, key=lambda item: item[0] == listener.fileno()):
            if fd in children:
                key = children.pop(fd)
                connection, child, _ = running.pop(key)
                status = os.waitpid(child, 0)[1]
                poll.unregister(fd)
                poll.unregister(key)
                os.close(fd)
                try:
                    connection.sendall(b"X" + status.to_bytes(4, "little"))
                except OSError:
                    pass
                connection.close()
                used = time.monotonic()
                try:
                    os.utime(base + ".sock")  # the least recently used copy makes room for others
                except OSError:
                    pass
            elif fd in running:
                connection, child, _ = running[fd]
                try:
                    number = connection.recv(1)
                except OSError:
                    number = b""
                if number:
                    os.kill(child, number[0])
                else:  # the launcher was killed, and the process group it stood for with it
                    poll.modify(fd, 0)
                    try:
                        os.killpg(child, signal.SIGKILL)
                    except ProcessLookupError:
                        os.kill(child, signal.SIGKILL)
            elif fd == listener.fileno():
                connection = _socket.socket(fileno=listener._accept()[0])
                fds = []
                try:
                    connection.settimeout(5)
                    peer = connection.getsockopt(_socket.SOL_SOCKET, _socket.SO_PEERCRED, 12)
                    caller, (umask, processors) = identity(int.from_bytes(peer[:4], "little"))
                    fds, *request = receive(connection)
                    connection.settimeout(None)
                    if caller != allowed or len(fds) != 4:
                        different = [pair for pair in zip(caller, allowed) if pair[0] != pair[1]]
                        raise PermissionError("confined or limited differently", different)
                    arguments = request[0]
                    script = arguments and arguments[0] not in (b"-", b"-c")
                    here = folder = b"/proc/self/fd/%d" % fds[3]
                    if script:
                        folder = os.path.dirname(os.path.realpath(os.path.join(here, arguments[0]), strict=True))
                    if shadowed(os.fsdecode(folder), names, absent):
                        raise FileExistsError("a file here would be imported instead")
                    if "matplotlib" in names and os.path.exists(here + b"/matplotlibrc"):
                        raise FileExistsError("matplotlibrc")
                    if any(stamp(path) != known for path, known in files.items()):
                        os.unlink(base + ".sock")  # so this process exits once it is idle
                        raise FileExistsError("an imported file has changed")
                    with warnings.catch_warnings():
                        warnings.simplefilter("ignore")  # about forking next to NumPy's idle threads
                        child = os.fork()
                except Exception as error:  # the launcher starts CPython itself instead
                    for open_fd in fds:
                        os.close(open_fd)
                    try:
                        connection.send(b"N" + repr(error).encode("utf-8", "replace"))
                    except OSError:
                        pass
                    connection.close()
                    continue
                if not child:
                    try:
                        connection.send(b"R")  # the launcher must no longer run the script itself
                        listener.close()
                        connection.close()
                        for other, _, pidfd in running.values():
                            other.close()
                            os.close(pidfd)
                        become(fds, *request, umask, chosen or processors, slots)
                        forget(*ours)
                    except BaseException as error:
                        os.write(2, f"error[PRY009]: could not run in a warm copy: {error!r}\n".encode())
                        os._exit(1)
                    return
                for open_fd in fds:
                    os.close(open_fd)
                pidfd = os.pidfd_open(child)
                running[connection.fileno()] = connection, child, pidfd
                children[pidfd] = connection.fileno()
                poll.register(connection.fileno(), select.POLLIN)
                poll.register(pidfd, select.POLLIN)


def start():
    import os

    base = os.environ["PR_YTHON_WARM_BASE"]
    try:
        allowed, (_, processors) = identity("self")
        prepared = prepare()
        # NumPy's import, for one, lets the process run on every processor.
        chosen = os.sched_getaffinity(0)
        serve(allowed, None if chosen == processors else chosen, *prepared)
    except BaseException as error:
        with open(base + ".bad", "w") as file:
            file.write(repr(error))
        os._exit(1)


start()
del sys.modules["sitecustomize"]
# The program's own sitecustomize, or the ImportError that tells `site` there is none.
import sitecustomize  # noqa: E402

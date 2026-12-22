# Runs inside CPython as `sitecustomize`, before the interpreter starts its program: see warm.rs.
# It imports what scripts use most and waits. For each script it forks a copy, gives it that
# script's streams, directory, arguments and environment, and lets it go on with CPython's own
# startup, as if the interpreter had just been started. The modules are out of sight until the
# script imports them. A copy is forked ahead of each script, and since taking an interpreter apart
# takes longer than most scripts, one that can prove nobody would notice leaves without doing that.
import sys

BOOT = __file__.rpartition("/")[0]


def prepare(shelf, packages):
    """Fills the shelf. Returns what a copy depends on: names another file could take over, names
    nothing provides, and the files that were read."""
    import os

    shelf.fill(packages)
    sys.stdout.flush()
    sys.stderr.flush()
    if os.fstat(1).st_size or os.fstat(2).st_size:
        raise SystemExit("the imports printed something, which every script must show")

    loaded = set(sys.modules) - shelf.fresh
    names = {name.partition(".")[0] for name in loaded | shelf.absent} - set(sys.builtin_module_names)
    files = {getattr(sys.modules[name], "__file__", None) for name in loaded}
    files.update(entry for entry in sys.path if entry)
    files.update(f"{entry}/{name}" for entry in sys.path if os.path.isdir(entry) for name in os.listdir(entry) if name.endswith(".pth"))
    files.add("/etc/localtime")
    if "matplotlib" in sys.modules:
        mpl = sys.modules["matplotlib"]
        config, cache = mpl.get_configdir(), mpl.get_cachedir()
        files.update((config, config + "/matplotlibrc", config + "/stylelib", mpl.matplotlib_fname()))
        files.update(f"{cache}/{name}" for name in os.listdir(cache) if name.startswith("fontlist"))
    if "ssl" in sys.modules:
        files.update(keep_context(sys.modules["ssl"]))
    files.discard(None)
    return names, shelf.absent, Files(files)


def keep_context(ssl):
    """Has the first TLS context a script asks for ready, since reading the certificates of all
    authorities takes longer than connecting. Returns the files that it depends on."""
    import functools
    import os

    make = ssl.create_default_context
    variables = "SSL_CERT_FILE", "SSL_CERT_DIR", "SSLKEYLOGFILE"
    ready = [(make(), [os.environ.get(name) for name in variables])]

    @functools.wraps(make)
    def create_default_context(purpose=ssl.Purpose.SERVER_AUTH, *, cafile=None, capath=None, cadata=None):
        if ready and purpose is ssl.Purpose.SERVER_AUTH and not (cafile or capath or cadata):
            context, setting = ready.pop()
            if setting == [os.environ.get(name) for name in variables]:
                return context
        return make(purpose, cafile=cafile, capath=capath, cadata=cadata)

    if ssl._create_default_https_context is make:
        ssl._create_default_https_context = create_default_context
    ssl.create_default_context = create_default_context
    return [path for path in ssl.get_default_verify_paths() if path and path.startswith("/")]


class Shelf:
    """Modules that are loaded but out of sight until a script imports them. An import then takes
    them, with whatever else it brings along, instead of reading and running their files."""

    LIBRARY = (
        "argparse ast asyncio base64 binascii bisect calendar cmath collections.abc concurrent.futures configparser"
        " contextlib copy csv dataclasses datetime decimal difflib email.message enum fnmatch fractions functools"
        " getpass glob gzip hashlib heapq hmac html.parser http.client http.server importlib.util inspect ipaddress"
        " itertools json locale logging math mimetypes operator pickle platform pprint queue random secrets shlex"
        " shutil signal socket sqlite3 ssl statistics string struct subprocess tarfile tempfile textwrap threading"
        " tomllib traceback types typing unicodedata urllib.request uuid warnings xml.etree.ElementTree zipfile zoneinfo"
        " importlib.metadata importlib.resources.readers mmap resource xml.dom.expatbuilder xml.dom.minidom"
        " _colorize _suggestions"  # which show an error
    ).split()
    # Packages checked to work the same from the shelf, and to let a process be forked.
    PACKAGES = {
        "PIL": ("PIL.Image", "PIL.ImageDraw", "PIL.ImageFont", "PIL.ImageOps", "PIL.ImageFilter", "PIL.ImageChops"),
        "numpy": ("numpy", "numpy.random"),
        "matplotlib": ("matplotlib", "matplotlib.pyplot"),
        "reportlab": ("reportlab.pdfgen.canvas", "reportlab.platypus"),
    }

    def __init__(self):
        import _warnings

        self.fresh = set(sys.modules)  # what every interpreter has when it starts
        self.importers = set(sys.path_importer_cache)
        self.path = set(sys.path)
        self.modules = {}
        self.needs = {}  # module -> the modules that importing it asks for, or makes without a file
        self.found = set()  # the modules that can be imported by themselves
        self.effects = {}  # module -> what its import does to others
        self.children = {}  # submodule -> the package that has it as an attribute
        self.absent = set()
        self.stores = [_warnings.filters]  # that imports are known to add to

    def fill(self, packages):
        """Imports everything, noting which import asks for which."""
        import _frozen_importlib as bootstrap
        import builtins

        loading = [None]  # the modules whose code is running

        class Absent:
            """Last in line, so it sees the modules nothing provides."""

            @staticmethod
            def find_spec(name, path=None, target=None):
                self.absent.add(name.partition(".")[0])

        def import_noted(name, globals=None, locals=None, fromlist=(), level=0):
            absolute = name
            if level:
                absolute = bootstrap._resolve_name(name, bootstrap._calc___package__(globals), level)
            asked = self.needs.setdefault(loading[-1], {})
            before = set(asked)
            for each in absolute, *(f"{absolute}.{item}" for item in fromlist or ()):
                if each.endswith("ImagePlugin") and each not in sys.modules:
                    self.load(each)  # so that what it registers is not taken for its importer's
            result = real_import(name, globals, locals, fromlist, level)
            if "*" in (fromlist or ()):
                fromlist = getattr(sys.modules[absolute], "__all__", ())
            names = [absolute[:end] for end, letter in enumerate(absolute + ".") if letter == "."]
            for each in *names, *(f"{absolute}.{item}" for item in fromlist or ()):
                if each in sys.modules and each not in before:
                    asked.pop(each, None)  # in the order asked, not that in which files were read
                    asked[each] = True
            return result

        def load_noted(spec):
            self.needs.setdefault(loading[-1], {})[spec.name] = True
            loading.append(spec.name)
            before = set(sys.modules)
            try:
                module = real_load(spec)
            finally:
                loading.pop()
            self.found.add(spec.name)
            made = set(sys.modules) - before - self.found - claimed - set(loading)
            self.needs.setdefault(spec.name, {}).update(dict.fromkeys(made, True))
            claimed.update(made)
            return module

        self.found.update(set(sys.modules) - self.fresh)  # what starting this imported itself
        claimed = set()
        real_import, builtins.__import__ = builtins.__import__, import_noted
        real_load, bootstrap._load_unlocked = bootstrap._load_unlocked, load_noted
        sys.meta_path.append(Absent)
        try:
            for name in self.LIBRARY:
                self.load(name)
            for package in packages:
                for name in self.PACKAGES[package]:
                    self.load(name)
                if package == "PIL" and "PIL.Image" in sys.modules:
                    self.load_formats()
        finally:
            sys.meta_path.remove(Absent)
            bootstrap._load_unlocked = real_load
            builtins.__import__ = real_import

    def load(self, name):
        """Imports `name`, and notes what that adds to lists and dictionaries of other modules."""
        import _frozen_importlib

        before = [store.copy() for store in self.stores]
        try:
            _frozen_importlib._gcd_import(name)
        except ImportError:
            return  # it is not installed, or needs a library that is not
        for store, old in zip(self.stores, before):
            if store == old:
                continue
            if isinstance(store, dict):
                self.effects.setdefault(name, []).append((store, dict(store), False))
                store.clear()
                store.update(old)
            else:
                first = bool(old) and store[len(store) - len(old) :] == old
                added = store[: len(store) - len(old)] if first else store[len(old) :]
                self.effects.setdefault(name, []).append((store, added, first))
                store[:] = old

    def load_formats(self):
        """Pillow's formats, which register themselves with `PIL.Image` when they are imported."""
        stores = [value for value in vars(sys.modules["PIL.Image"]).values() if type(value) in (dict, list)]
        self.stores += stores
        for plugin in sys.modules["PIL"]._plugins:
            self.load("PIL." + plugin)

    def close(self):
        """Puts everything out of sight, and has imports look here first."""
        import importlib.util
        import warnings

        for name in set(sys.modules) - self.fresh:
            self.modules[name] = sys.modules[name]
        for name, module in self.modules.items():
            parent, _, child = name.rpartition(".")
            package = self.modules.get(parent) or sys.modules.get(parent)
            if package and vars(package).get(child) is module:
                self.children[name] = package
        importer = importlib._bootstrap.BuiltinImporter
        self.find_elsewhere = importer.find_spec
        self.spec, self.finder = importlib._bootstrap.ModuleSpec, importlib._bootstrap_external.PathFinder
        # A copy ends its own startup by asking for these two.
        self.missing = {name for name in ("sitecustomize", "usercustomize") if importlib.util.find_spec(name) is None}
        importer.find_spec = self.find_spec
        # Has C code forget the filters that an import may have set for a while.
        warnings.warn_explicit("", ImportWarning, "", 1)
        self.put_back()

    def put_back(self):
        """Takes out of sight again what was imported from here, and what Python knows about the
        directories that were searched."""
        for name in set(sys.path_importer_cache) - self.importers:
            del sys.path_importer_cache[name]
        for name in set(sys.modules) - self.fresh:
            del sys.modules[name]
            if name in self.children:
                delattr(self.children[name], name.rpartition(".")[2])

    def with_needs(self, name, found=None):
        """`name` and all modules its import brings along, in the order in which they are complete."""
        found = {} if found is None else found
        if name in self.modules and name not in found:
            found[name] = False
            for each in name.rpartition(".")[0], *self.needs.get(name, ()):
                self.with_needs(each, found)
            del found[name]
            found[name] = True
        return found

    def find_spec(self, name, path=None, target=None):
        """Stands in for the first of Python's importers, that of built-in modules."""
        # Who only asks where a module is, as `importlib.util.find_spec` does, gets the real answer.
        if name in self.found and sys._getframe(2).f_code.co_name == "_find_and_load_unlocked":
            wanted = self.with_needs(name)
            if self.is_found_first(name, wanted):
                return self.spec(name, self, loader_state=wanted)
        if name in self.missing and self.path.issuperset(sys.path):
            raise ModuleNotFoundError(f"No module named {name!r}", name=name)
        return self.find_elsewhere(name, path, target)

    def is_found_first(self, name, wanted):
        """Whether Python's own search would come to these modules, and not to others by the same
        names in directories that the script has put before the library."""
        parent = name.rpartition(".")[0]
        if parent:
            return sys.modules.get(parent) is (self.modules.get(parent) or sys.modules.get(parent))
        if name in sys.builtin_module_names:
            return True
        names = {each for each in wanted if "." not in each and each not in sys.builtin_module_names}
        # An extension module cannot be loaded a second time, so NumPy keeps what it was loaded with.
        if not names.isdisjoint(self.PACKAGES):
            names = {name}
        for entry in sys.path:
            if entry in self.path:
                return True
            finder = self.finder._path_importer_cache(entry)
            if finder and any(finder.find_spec(each) for each in names):
                return False
        return False

    def take(self, name):
        """Does what importing `name` does, for a module that is ready."""
        module = sys.modules[name] = self.modules[name]
        if name in self.children:
            setattr(self.children[name], name.rpartition(".")[2], module)
        for store, added, first in self.effects.get(name, ()):
            if isinstance(store, dict):
                store.update(added)
            else:
                store[:] = added + store if first else store + added
        if name == "logging":
            import time

            module._startTime = time.time_ns()
        elif name == "numpy.random":
            module.seed()

    def create_module(self, spec):
        """With `exec_module`, makes this the loader of modules that need no loading."""
        for name in spec.loader_state:
            if name not in sys.modules:
                self.take(name)
        module = sys.modules[spec.name]
        spec.loader_state = module.__spec__  # which the import now replaces for a moment
        return module

    @staticmethod
    def exec_module(module):
        module.__spec__ = module.__spec__.loader_state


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


FUNCTIONS = {}


def call(name, *words):
    """Calls the C function `name`, which takes and returns machine words."""
    # Not the ctypes package, which a script may go on to import itself.
    import _ctypes

    if not FUNCTIONS:
        word = type(_ctypes._SimpleCData)("word", (_ctypes._SimpleCData,), {"_type_": "P"})
        flags = {"_flags_": _ctypes.FUNCFLAG_CDECL | _ctypes.FUNCFLAG_PYTHONAPI, "_restype_": word}
        FUNCTIONS[None] = word, type(_ctypes.CFuncPtr)("function", (_ctypes.CFuncPtr,), flags)
    word, function = FUNCTIONS[None]
    if name not in FUNCTIONS:
        FUNCTIONS[name] = function(_ctypes.dlsym(_ctypes.dlopen(None, 0), name))
    return FUNCTIONS[name](*map(word, words)) or 0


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


class Files:
    """What was read to get here, and whether it is still the same. Hears of changes from the kernel,
    since asking about hundreds of files takes longer than most scripts."""

    # File systems on which the kernel sees all changes: ext4, Btrfs, XFS, tmpfs, overlayfs, F2FS,
    # ZFS and bcachefs. Others may be changed from another computer.
    LOCAL = frozenset((0xEF53, 0x9123683E, 0x58465342, 0x01021994, 0x794C7630, 0xF2F52010, 0x2FC12FC1, 0xCA451A4E))
    CHANGES = 0x2 | 0x4 | 0x400 | 0x800  # IN_MODIFY, IN_ATTRIB, IN_DELETE_SELF and IN_MOVE_SELF

    def __init__(self, paths):
        import os
        import select

        self.changes = call("inotify_init1", os.O_NONBLOCK | os.O_CLOEXEC) & 0xFFFFFFFF
        if self.changes >> 31:
            self.changes = os.eventfd(0)  # which never has anything to report
        # Another file could take the place of a link, or of a directory on Python's path.
        unwatched = {path for path in paths if path in sys.path or os.path.islink(path) or not self.watch(path)}
        folders = {folder: self.watch(folder) for folder in set(map(os.path.dirname, paths))}
        unwatched.update(path for path in paths if not folders[os.path.dirname(path)])
        self.stamps = {path: stamp(path) for path in paths}
        self.unwatched = {path: self.stamps[path] for path in unwatched}
        self.poll = select.poll()
        self.poll.register(self.changes, select.POLLIN)

    def watch(self, path):
        """Has the kernel report changes, if it would report all."""
        import os

        name = os.fsencode(path) + b"\0"
        at, found = call("malloc", len(name)), call("calloc", 1, 1 << 10)
        memory(at, name)
        call("statfs", at, found)  # leaves zeros if there is no such file
        local = int.from_bytes(memory(found, 8), "little") in self.LOCAL
        watched = local and call("inotify_add_watch", self.changes, at, self.CHANGES) >> 31 & 1 == 0
        call("free", at)
        call("free", found)
        return watched

    def are_same(self):
        """Whether nothing has changed, as far as is known without asking about each file."""
        return not self.poll.poll(0) and all(stamp(path) == known for path, known in self.unwatched.items())

    def look(self):
        """Finds out whether what the kernel reported makes a difference, and if not, forgets it."""
        import array
        import fcntl
        import os
        import termios

        size = array.array("i", [0])
        fcntl.ioctl(self.changes, termios.FIONREAD, size)
        if any(stamp(path) != known for path, known in self.stamps.items()):
            return False
        os.read(self.changes, size[0])  # and leaves what was reported meanwhile
        return True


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


def contents(path):
    """The bytes of a small file, read without the layers of `open`."""
    import posix

    file = posix.open(path, posix.O_RDONLY | posix.O_CLOEXEC)
    try:
        return posix.read(file, 1 << 16)
    finally:
        posix.close(file)


def used_pages():
    """The memory that this copy did not get from `fork` but had to ask for, page by page, when it
    first used it: pairs of a range and the advice to `madvise` that gets it at once."""
    import array

    read, write = 22, 23  # MADV_POPULATE_READ, which is for files, and MADV_POPULATE_WRITE
    found = {}
    with open("/proc/self/maps") as file:
        areas = [line.split() for line in file]
    with open("/proc/self/pagemap", "rb") as file:
        for span, access, *_, inode in (area[:5] for area in areas):
            start, end = (int(address, 16) for address in span.split("-"))
            if access[0] != "r" or access[3] != "p" or start >> 47:
                continue
            file.seek(start >> 12 << 3)
            for page, entry in enumerate(array.array("Q", file.read((end - start) >> 12 << 3)), start >> 12):
                of_file, own = entry >> 61 & 1, entry >> 56 & 1
                if entry >> 63 and (of_file or own and access[1] == "w"):
                    found[page] = read if of_file else write
    return found


def identity(pid):
    """What must be the same for `pid` to run code in this process and the reverse. A process
    confined by seccomp or Landlock has one of the first two set, and is never served."""
    import posix

    root = f"/proc/{pid}/"
    status = dict(line.split(b":\t", 1) for line in contents(root + "status").split(b"\n") if b":\t" in line)
    if status[b"NoNewPrivs"] != b"0" or status[b"Seccomp"] != b"0" or int(status[b"SigBlk"], 16):
        raise PermissionError("confined, or with blocked signals")
    # The launcher ignores SIGPIPE itself, and CPython SIGXFSZ too.
    if int(status[b"SigIgn"], 16) & ~(1 << 12 | (1 << 24 if pid == "self" else 0)):
        raise PermissionError("with ignored signals")
    same = [status[key] for key in (b"Uid", b"Gid", b"Groups", b"CapInh", b"CapPrm", b"CapEff", b"CapBnd", b"CapAmb")]
    same += [posix.readlink(root + "ns/" + name) for name in sorted(posix.listdir(root + "ns"))]
    same.append(posix.readlink(root + "root"))
    same += [contents(root + name) for name in ("cgroup", "limits", "oom_score_adj")]
    try:
        same.append(contents(root + "attr/current"))
    except OSError:
        pass  # no security module
    values = contents(root + "stat").rpartition(b")")[2].split()
    same.append(values[15:17] + values[37:39])  # priority, nice and scheduling policy
    return same, (int(status[b"Umask"], 8), posix.sched_getaffinity(int(pid) if pid != "self" else 0))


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


def become(fds, arguments, environment, umask, processors, slots, leaving):
    """Turns a fresh copy of this process into an interpreter started for the request."""
    import os
    import posix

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
    leaving.streams = sys.stdout, sys.stderr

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


def forget(shelf):
    """Leaves a copy only the modules and the `__main__` that a starting CPython has."""
    shelf.put_back()
    # Not one of the frozen objects, so that at exit the collector finds the script's own
    # objects while the modules they use still work.
    main = type(sys)("__main__")
    main.__dict__.update(sys.modules["__main__"].__dict__)
    sys.modules["__main__"] = main


class Leaving:
    """Ends a script's process without taking the interpreter apart first, if nobody can tell."""

    # Extension modules whose objects hold only memory, and what the kernel takes back.
    PLAIN = frozenset(
        "_csv _elementtree _hashlib _json _queue _random _socket _sre _ssl _struct array collections datetime decimal"
        " functools itertools mmap numpy operator pyexpat re select socket sqlite3 subprocess unicodedata"
        " xml.etree.ElementTree zlib".split()
    )
    DEPTH = 64
    STACK = 1 << 14

    def __init__(self):
        """Made before the imports, so that `leave` is the last thing to run at exit."""
        import atexit

        self.modules = {}  # those that are safe to leave without taking apart
        self.filters = self.streams = ()
        self.has_foreign = False  # whether the script loaded a library that may act at exit
        self.report = None  # the socket where the first process hears that a script has ended
        self.trial = None  # where a trial run reports how it ended
        self.route = self.slot = None
        self.pages = []  # what scripts use, as arguments of `madvise`
        # The kernel puts the program's arguments where the stack starts. The first calls are below.
        self.stack = int(contents("/proc/self/stat").rpartition(b")")[2].split()[25]) - self.STACK
        self.calls = call("calloc", self.DEPTH, 8)
        self.core = set()  # the types of the interpreter itself, and those `call` uses
        found = [object]
        while found:
            kind = found.pop()
            if kind not in self.core:
                self.core.add(kind)
                found += type.__subclasses__(kind)
        atexit.register(self.leave)
        atexit.register(call, "backtrace", self.calls, self.DEPTH)

    def know(self, shelf, report):
        """Takes note of what the modules on the shelf bring with them, which shows in no output."""
        import _warnings

        self.modules, self.report = shelf.modules, report
        if "ctypes" in shelf.modules:
            shelf.modules["ctypes"]._dlopen = self.open_library
        self.filters = list(_warnings.filters)
        for effects in shelf.effects.values():
            for store, added, _ in effects:
                if store is _warnings.filters:
                    self.filters += added

    def open_library(self, *options):
        """Stands in for `dlopen` in the `ctypes` package."""
        import _ctypes

        self.has_foreign = True
        return _ctypes.dlopen(*options)

    def seen(self):
        """The C functions that this process is leaving through, and the start of its stack."""
        return memory(self.calls, 8 * self.DEPTH), memory(self.stack, self.STACK)

    def learn(self, endings):
        """Finds where on the stack CPython keeps the exit code, from the known codes of trial runs
        and what they left there. Before 3.14 `sys.exit` ends in another way, and nothing is found."""
        routes = {route for _, route, _ in endings}
        slots = range(0, self.STACK, 4)
        for code, _, stack in endings:
            slots = [at for at in slots if stack[at : at + 4] == code.to_bytes(4, "little")]
        if len(routes) == 1 and slots:
            self.route, self.slot = routes.pop(), slots[-1]

    def expect(self, pages):
        """Takes note of the pages that trial runs used, with neighbours as one range."""
        for page, advice in sorted(pages):
            if self.pages and self.pages[-1][2] == advice and sum(self.pages[-1][:2]) == page << 12:
                self.pages[-1][1] += 1 << 12
            else:
                self.pages.append([page << 12, 1 << 12, advice])

    def leave(self):
        """Runs at exit when all that is left is to take the interpreter apart."""
        import posix

        if self.trial is not None:
            with open(self.trial, "wb") as file:
                file.write(b"".join(self.seen()))
                file.writelines(b"%d %d\n" % page for page in used_pages().items())
                file.flush()
                posix._exit(0)
        try:
            route, stack = self.seen()
            if self.slot is not None and route == self.route and self.is_unnoticed():
                for stream in self.streams:
                    stream.flush()
                call("fflush", 0)
                self.end(stack[self.slot])
        except Exception:
            pass  # CPython goes on, and says what is wrong
        if b"PR_YTHON_EXPLAIN" in posix.environ:
            posix.write(2, b"  note: taking the interpreter apart, since the script would notice otherwise\n")
        self.streams = ()  # which are written out when nothing refers to them any more

    def end(self, code):
        """Ends this process. The kernel takes back its memory before it closes its files, which
        would keep whoever reads the output waiting, so this closes them and says so first."""
        import posix

        import _socket

        try:
            sender = _socket.socket(_socket.AF_UNIX, _socket.SOCK_DGRAM)
            for name in posix.listdir("/proc/self/fd"):
                if int(name) != sender.fileno():
                    call("close", int(name))
            sender.sendto(b"%d %d" % (posix.getpid(), code), _socket.MSG_DONTWAIT, self.report)
        finally:  # the first process also sees this one go
            posix._exit(code)

    def is_unnoticed(self):
        """Whether everything the script leaves behind would go without a trace."""
        import _thread
        import _warnings
        import gc

        if (sys.stdout, sys.stderr) != self.streams or isinstance(getattr(sys, "last_exc", None), KeyboardInterrupt):
            return False
        if _thread._count() or "_interpreters" in sys.modules and len(sys.modules["_interpreters"].list_all()) > 1:
            return False
        if any(entry[0] != "ignore" for entry in _warnings.filters if entry not in self.filters):
            return False  # warnings about files left open are off otherwise
        if self.has_foreign:
            return False
        for name, module in sys.modules.items():
            file = getattr(module, "__file__", None) or ""
            if file.endswith(".so") and "/lib-dynload/" not in file and self.modules.get(name) is not module:
                return False
        # The collector leaves out what was there before the fork.
        objects = gc.get_objects()
        lasting = {kind for kind in set(map(type, objects)) if not self.is_plain(kind)}
        return not lasting or all(self.is_done(item) for item in objects if type(item) in lasting)

    def is_plain(self, kind):
        """Whether every object of this type goes without a trace."""
        names = {part.__name__ for part in kind.__mro__ if part in self.core}
        if names & {"generator", "coroutine", "async_generator", "_TextIOBase", "BufferedWriter", "BufferedRandom"}:
            return False
        if kind in self.core:
            return True
        if "_IOBase" in names:
            return False  # closes itself, in its own way
        for part in kind.__mro__:
            own = vars(part)
            if part in self.core or "_field_defaults" in own:
                continue
            if "__firstlineno__" in own and "__del__" not in own:
                continue
            modules = {part.__module__, part.__module__.partition(".")[0]}
            if not modules & self.PLAIN or part.__name__ in ("Connection", "Blob"):
                return False
        return True

    def is_done(self, item):
        """Whether this object, of a type that is not plain, has nothing left to do."""
        kind = type(item)
        if kind.__name__ == "generator":
            return not item.gi_suspended
        if kind.__module__ == "sqlite3" and kind.__name__ == "Connection":
            kind.close(item)  # as its end would, taking back what was not committed
            return True
        if kind.__module__ == "zipfile" and kind.__name__ == "ZipFile":
            return item.fp is None or item.mode == "r"  # or it has a directory to write
        if any(item is stream or item is stream.buffer for stream in self.streams):
            return True
        return bool(getattr(item, "closed", False)) or kind in self.core and not item.writable()


def fork():
    import os

    import _warnings

    # Without a warning about NumPy's idle threads, and with the same list of filters: C code that
    # met another would go by that one from then on.
    _warnings.filters.insert(0, ("ignore", None, DeprecationWarning, None, 0))
    child = os.fork()
    del _warnings.filters[0]
    if not child:
        os.setpgid(0, 0)
    return child


# Uses what scripts use most in ordinary ways. Its process shows which memory that takes.
PRACTICE = """
import contextlib, io, json, re, sqlite3, subprocess, sys, urllib.request
base = sqlite3.connect(":memory:")
base.execute("create table t(a, b)")
base.executemany("insert into t values(?, ?)", [(1, "a"), (2, "b")])
base.execute("select a, count(*) from t where b like 'a%' group by a order by a").fetchall()
base.close()
re.sub(r"(\\w+)\\s*", r"\\1", json.dumps(json.loads('{"a": [1, 2.5, null]}'), indent=1))
with contextlib.suppress(OSError):
    urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:0/", headers={"a": "b"}), timeout=1)
with contextlib.suppress(ImportError):
    from PIL import Image, ImageDraw
    image = Image.new("RGB", (300, 200), "white").resize((150, 100))
    ImageDraw.Draw(image).rectangle((1, 1, 9, 9), fill=(1, 2, 3))
    for kind in "PNG", "JPEG":
        image.save(file := io.BytesIO(), kind)
        Image.open(file).convert("L").getpixel((1, 1))
with contextlib.suppress(ImportError):
    import numpy
    values = numpy.random.default_rng(1).random((150, 150))
    print((values @ values).sum(), values.mean(axis=0)[:3], numpy.linalg.norm(values[values > 0.5]))
sys.exit(57)
"""


def is_trial(base, shelf, leaving, begin):
    """Has short programs show how CPython ends. Returns true in the copies that run them."""
    import os
    import select

    script = base + ".try"
    with open(script, "w") as file:
        file.write(PRACTICE)
    text = b"raise SystemExit(201)\n"
    endings, pages = [], set()
    imports = b"import " + ", ".join(shelf.LIBRARY).encode() + b"\nraise SystemExit(91)"
    for code, *arguments in ((0, "-c", "0"), (1, "-c", "import no_module_has_this_name"), (91, "-c", imports), (57, script), (201, "-")):
        report, end = os.pipe()
        program, typed = os.pipe()
        os.write(typed, text)
        os.close(typed)
        child = fork()
        if not child:
            leaving.trial = end
            os.close(report)
            fds = [program, os.open("/dev/null", os.O_WRONLY), os.open("/dev/null", os.O_WRONLY), os.open("/", os.O_RDONLY)]
            environment = [name + b"=" + value for name, value in os.environb.items()]
            begin(fds, list(map(os.fsencode, arguments)), environment, 0o77, os.sched_getaffinity(0))
            return True
        os.close(end)
        os.close(program)
        parts = []
        poll = select.poll()
        poll.register(report, select.POLLIN)
        while poll.poll(5000) and (part := os.read(report, 1 << 16)):
            parts.append(part)
        os.close(report)
        os.kill(child, 9)
        os.waitpid(child, 0)
        seen = b"".join(parts)
        route, stack = 8 * leaving.DEPTH, 8 * leaving.DEPTH + leaving.STACK
        if len(seen) < stack:
            break
        endings.append((code, seen[:route], seen[route:stack]))
        pages.update(tuple(map(int, line.split())) for line in seen[stack:].splitlines())
    else:
        leaving.expect(pages)
        leaving.learn(endings)
    os.unlink(script)
    return False


def accept(connection, allowed, chosen, names, absent, files):
    """The request that came in on `connection`, if a copy of this process can run it just as a new
    interpreter would: what `become` takes first."""
    import os

    import _socket

    connection.settimeout(5)
    peer = connection.getsockopt(_socket.SOL_SOCKET, _socket.SO_PEERCRED, 12)
    caller, (umask, processors) = identity(int.from_bytes(peer[:4], "little"))
    fds, arguments, environment = receive(connection)
    try:
        connection.settimeout(None)
        if caller != allowed or len(fds) != 4:
            different = [pair for pair in zip(caller, allowed) if pair[0] != pair[1]]
            raise PermissionError("confined or limited differently", different)
        script = arguments and arguments[0] not in (b"-", b"-c")
        here = folder = b"/proc/self/fd/%d" % fds[3]
        if script:
            folder = os.path.dirname(os.path.realpath(os.path.join(here, arguments[0]), strict=True))
        if shadowed(os.fsdecode(folder), names, absent):
            raise FileExistsError("a file here would be imported instead")
        if "matplotlib" in names and os.path.exists(here + b"/matplotlibrc"):
            raise FileExistsError("matplotlibrc")
        if not files.are_same():
            raise FileExistsError("an imported file has changed")
    except BaseException:
        for fd in fds:
            os.close(fd)
        raise
    os.close(files.changes)
    return fds, arguments, environment, umask, chosen or processors


def stand_by(listener, control, pages, *known):
    """Waits, in a copy made ahead, for a script to run. Tells the first process when it has one,
    by passing on the connection to its launcher."""
    import array
    import os
    import select

    import _socket

    # What the first script would otherwise wait for: imports, and this copy's own pages.
    identity("self")
    shadowed("/", *known[2:4])
    stream(sys.stdout, 1, "<stdout>", "w")
    poll = select.poll()
    poll.register(listener.fileno(), select.POLLIN)
    poll.register(control.fileno(), select.POLLIN)
    if not poll.poll(0):
        for area in pages:
            call("madvise", *area)
    while True:
        if any(event & ~select.POLLIN or fd == control.fileno() for fd, event in poll.poll()):
            os._exit(0)  # the first process is through
        connection = _socket.socket(fileno=listener._accept()[0])
        try:
            request = accept(connection, *known)
        except Exception as error:  # the launcher starts CPython itself instead
            try:
                connection.send(b"N" + repr(error).encode("utf-8", "replace"))
            except OSError:
                pass
            connection.close()
            continue
        passed = array.array("i", [connection.fileno()])
        control.sendmsg([b"R"], [(_socket.SOL_SOCKET, _socket.SCM_RIGHTS, passed)])
        connection.send(b"R")  # the launcher must no longer run the script itself
        connection.close()
        listener.close()
        control.close()
        return request


class Server:
    """The first process: keeps a copy ready, and stands between scripts and their launchers."""

    IDLE = 300  # seconds to wait for another script

    def __init__(self, base, files, become_ready):
        import os
        import select
        import time

        import _socket

        self.base = base
        self.files = files
        self.become_ready = become_ready
        self.listener = _socket.socket(_socket.AF_UNIX, _socket.SOCK_STREAM)
        path = f"{base}.{os.getpid()}"
        self.listener.bind(path)
        self.listener.listen(64)
        self.ended = _socket.socket(_socket.AF_UNIX, _socket.SOCK_DGRAM)
        self.ended.bind(base + ".end")
        os.unlink(base + ".packages")
        os.unlink(base + ".out")
        os.rename(path, base + ".sock")
        self.inode = os.stat(base + ".sock").st_ino
        self.ready = None  # the copy that waits
        self.launchers = {}  # script's process -> connection to its launcher
        self.poll = select.poll()
        self.actions = {}  # descriptor -> what to do when it can be read
        self.watch(self.ended.fileno(), self.hear_end)
        self.watch(files.changes, self.hear_change)
        self.now = time.monotonic
        self.used = self.now()
        self.open = True

    def watch(self, fd, action, *arguments):
        import select

        self.actions[fd] = action, arguments
        self.poll.register(fd, select.POLLIN)

    def unwatch(self, fd):
        del self.actions[fd]
        self.poll.unregister(fd)

    def close_if_done(self):
        """Stops taking scripts when none has come for a while, or when another process has taken
        over the socket's name. A copy that has just taken one still runs it."""
        import os

        import _socket

        def named():
            try:
                return os.stat(self.base + ".sock").st_ino == self.inode
            except OSError:
                return False

        if self.open and self.now() - self.used > self.IDLE and not self.launchers and named():
            os.unlink(self.base + ".sock")
        if self.open and not named():
            self.open = False
            self.listener.shutdown(_socket.SHUT_RDWR)

    def serve(self):
        """Returns only in a copy that has become the interpreter of a script."""
        import os

        while True:
            self.close_if_done()
            if self.ready is None and not self.open and not self.launchers:
                os.unlink(self.base + ".end")
                os._exit(0)
            # One at a time: what an action closes, another may get as a new descriptor.
            needed = self.ready is None and self.open
            # Most scripts end sooner than a copy is made, and their launchers would wait for it.
            events = self.poll.poll(5 * bool(self.launchers) if needed else 15000)
            if needed and not events and self.make_ready():
                return
            for fd, _ in events[:1]:
                action, arguments = self.actions[fd]
                action(*arguments)

    def make_ready(self):
        """Forks a copy that waits for a script. Returns true in the copy, once it has one."""
        import gc
        import os

        import _socket

        gc.collect()
        gc.freeze()
        ours, theirs = _socket.socketpair(_socket.AF_UNIX, _socket.SOCK_SEQPACKET)
        child = fork()
        if not child:
            try:
                for connection in ours, self.ended, *self.launchers.values():
                    connection.close()
                for action, arguments in self.actions.values():
                    if action == self.reap:
                        os.close(arguments[1])
                self.become_ready(self.listener, theirs)
            except BaseException as error:
                os.write(2, f"error[PRY009]: could not run in a warm copy: {error!r}\n".encode())
                os._exit(1)
            return True
        theirs.close()
        self.ready = child
        self.watch(ours.fileno(), self.hear_start, child, ours)
        pidfd = os.pidfd_open(child)
        self.watch(pidfd, self.reap, child, pidfd)
        return False

    def hear_change(self):
        """A file that was imported may have changed, and copies refuse scripts until this looks."""
        import os

        if not self.files.look():
            self.unwatch(self.files.changes)
            os.unlink(self.base + ".sock")  # so this process exits

    def hear_start(self, child, control):
        """The copy that waited has taken a script, or is gone."""
        import array

        import _socket

        passed = control.recvmsg(1, _socket.CMSG_SPACE(4))[1]
        self.unwatch(control.fileno())
        self.ready = None
        if passed:
            connection = _socket.socket(fileno=array.array("i", passed[0][2])[0])
            self.launchers[child] = connection
            self.watch(connection.fileno(), self.pass_signal, child, connection)
        control.close()

    def hear_end(self):
        """A script says that it is about to leave with an exit code."""
        child, code = map(int, self.ended.recv(64).split())
        self.report(child, code << 8)

    def reap(self, child, pidfd):
        import os

        status = os.waitpid(child, 0)[1]
        self.unwatch(pidfd)
        os.close(pidfd)
        self.report(child, status)

    def report(self, child, status):
        """Tells the launcher of a script how it ended, once."""
        import os

        connection = self.launchers.pop(child, None)
        if connection is None:
            return
        self.unwatch(connection.fileno())
        try:
            connection.sendall(b"X" + status.to_bytes(4, "little"))
        except OSError:
            pass
        connection.close()
        self.used = self.now()
        try:
            os.utime(self.base + ".sock")  # the least recently used copy makes room for others
        except OSError:
            pass

    def pass_signal(self, child, connection):
        """Sends a script the signal its launcher got, or ends it if the launcher was killed, and
        the process group that it stood for with it."""
        import os

        try:
            number = connection.recv(1)
        except OSError:
            number = b""
        if number:
            os.kill(child, number[0])
            return
        self.poll.modify(connection.fileno(), 0)
        try:
            os.killpg(child, 9)
        except ProcessLookupError:
            os.kill(child, 9)


def start():
    import os

    base = os.environ.pop("PR_YTHON_WARM_BASE")
    try:
        # Undo what starting this process changed.
        del os.environ["PYTHONPATH"], sys.modules["sitecustomize"]
        sys.path.remove(BOOT)
        sys.path_importer_cache.pop(BOOT, None)
        shelf = Shelf()
        allowed, (_, processors) = identity("self")
        leaving = Leaving()
        with open(base + ".packages", encoding="utf-8") as file:
            names, absent, files = prepare(shelf, file.read().split())
        # NumPy's import, for one, lets the process run on every processor.
        chosen = os.sched_getaffinity(0)
        known = allowed, None if chosen == processors else chosen, names, absent, files
        slots = startup_slots(sys.orig_argv[2])
        shelf.close()
        leaving.know(shelf, base + ".end")

        def begin(*request):
            become(*request, slots, leaving)
            forget(shelf)

        if not is_trial(base, shelf, leaving, begin):
            Server(base, files, lambda *sockets: begin(*stand_by(*sockets, leaving.pages, *known))).serve()
    except BaseException as error:
        with open(base + ".bad", "w") as file:
            file.write(repr(error))
        os._exit(1)


start()
# The program's own sitecustomize, or the ImportError that tells `site` there is none.
import sitecustomize  # noqa: E402

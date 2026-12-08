# OSError subclasses picked by errno, ImportError, and os.kill's errors.
for cls in (ProcessLookupError, ChildProcessError, BrokenPipeError, ConnectionError, ConnectionRefusedError, ImportError, ModuleNotFoundError, BlockingIOError, InterruptedError):
    try:
        raise cls("boom")
    except OSError as e:
        print("os", type(e).__name__, e)
    except ImportError as e:
        print("imp", type(e).__name__, e, isinstance(e, Exception))
print(issubclass(BrokenPipeError, ConnectionError), issubclass(ModuleNotFoundError, ImportError))
import os
for pid, sig in [(2000000000, 0), (1, 0), (os.getpid(), 0)]:
    try:
        print(os.kill(pid, sig))
    except ProcessLookupError as e:
        print("lookup", e, e.errno, e.strerror, e.filename, repr(e))
    except PermissionError as e:
        print("perm", e, e.errno, repr(e))

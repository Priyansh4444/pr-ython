# Permissions, times, directory entries, CPUs and the process, with what the functions refuse.
import os, tempfile
from pathlib import Path
def refused(f, *args, **kw):
    try: return f(*args, **kw)
    except Exception as e: return type(e).__name__, str(e)
cpus = os.sched_getaffinity(0)
print(sorted(cpus) == sorted(os.sched_getaffinity(os.getpid())), len(cpus) == os.process_cpu_count(), type(cpus).__name__)
one = {min(cpus)}
os.sched_setaffinity(0, one)
print(os.sched_getaffinity(0) == one, os.process_cpu_count())
os.sched_setaffinity(0, cpus)
print(refused(os.sched_setaffinity, 0, []), refused(os.sched_getaffinity, 2**22 + 5))
with tempfile.TemporaryDirectory() as top:
    os.chdir(top)
    Path("f").write_text("hello"); os.mkdir("d"); os.symlink("f", "l"); os.symlink("gone", "broken"); os.symlink("d", "dl")
    for mode in (0o600, 0o755, 0o444):
        os.chmod("f", mode)
        print(oct(os.stat("f").st_mode), [os.access("f", m) for m in (os.F_OK, os.R_OK, os.W_OK, os.X_OK, os.R_OK | os.W_OK)])
    os.chmod(Path("f"), mode=0o644)
    print(os.access("none", os.F_OK), refused(os.chmod, "none", 0o600), refused(os.chmod, 1.5, 0o600), refused(os.access, 5, 0))
    for times in ((1, 2), (1.5, 1234567890.123456789), (-1.25, 0.1), (1e9, 1e9 + 1e-7)):
        os.utime("f", times)
        s = os.stat("f")
        print(s.st_atime, s.st_mtime, s.st_atime_ns, s.st_mtime_ns, os.path.getmtime("f") == s.st_mtime, os.path.getatime("f"))
    os.utime("f", ns=(1_000_000_001, 2_999_999_999)); s = os.stat("f")
    print(s.st_atime_ns, s.st_mtime_ns, s.st_size, s.st_nlink, s.st_uid == os.getuid(), s.st_gid == os.getgid(), os.path.getctime("f") == s.st_ctime)
    print(refused(os.utime, "none"), os.utime("f"), os.stat("f").st_mtime > 1e9)
    def shown(e): return e.name, e.path, repr(e), e.is_dir(), e.is_file(), e.is_symlink(), e.is_dir(follow_symlinks=False), e.is_file(follow_symlinks=False)
    with os.scandir() as entries: print(sorted(map(shown, entries)), list(entries))
    print(sorted(e.path for e in os.scandir("d/..")), sorted(e.path for e in os.scandir("./")), sorted(os.scandir("d")), [e.name for e in os.scandir(Path("."))] == os.listdir())
    for e in sorted(os.scandir("."), key=lambda e: e.name):
        print(e.name, refused(lambda: e.stat().st_size if e.is_file() else e.stat().st_mode), e.stat(follow_symlinks=False).st_ino == e.inode(), os.fspath(e), os.path.join("x", e) )
        if e.is_file(): print(open(e).read())
    print(refused(os.scandir, "none"), refused(os.scandir, "f"), refused(os.scandir, 1.5))
    it = os.scandir("."); next(it); it.close(); print(next(it, "closed"))
    os.truncate("f", 2); print(open("f").read(), refused(os.truncate, "d", 1)); os.truncate("f", 4); print(open("f", "rb").read())
    os.makedirs("a/b/c"); Path("a/x").touch(); os.removedirs("a/b/c"); print(os.listdir("a"), refused(os.removedirs, "a"))
    old = os.umask(0o077); Path("private").touch(); print(oct(os.stat("private").st_mode), oct(os.umask(old)))
    print(repr(os.lstat("l")).startswith("os.stat_result(st_mode=41471, st_ino="), os.path.ismount("/"), os.path.ismount("d"), os.path.ismount("none"))
    os.chdir("/")
os.environ["PRY_X"] = "val"
for text in ("$PRY_X/a", "${PRY_X}b$PRY_X", "$PRY_Xb $NOPE_1 ${NOPE_2}", "$", "a$", "${", "${PRY_X", "${}", "$é $PRY_X.é"): print(os.path.expandvars(text), end="|")
print(os.path.normcase("A/b"), os.path.splitdrive("/a/b"), os.fsencode("é"), os.fsdecode(b"a\xc3\xa9"), os.fsencode(b"x"), os.fsdecode(Path("p")))
print(len(os.urandom(8)), os.urandom(0), os.isatty(0), os.strerror(2), os.strerror(13), os.getppid() > 0, os.geteuid() == os.getuid(), os.getegid() == os.getgid())
print(len(os.getloadavg()), type(os.getloadavg()[0]).__name__, os.error is OSError, os.altsep, os.EX_OK)

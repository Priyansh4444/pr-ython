import os
import subprocess
import time
from subprocess import DEVNULL, PIPE, STDOUT, Popen

os.environ["PATH"] = "/usr/bin:/bin"


def attempt(work):
    try:
        print(repr(work()))
    except Exception as error:
        print(type(error).__name__, error)


# Reading from a program that goes on.
program = Popen(["sh", "-c", "echo one; echo two; printf 'three'"], stdout=PIPE, text=True)
print(program.stdout.readline(), program.stdout.read(2), program.stdout.read(), program.stdout.read())
print(program.wait(), program.poll(), program.returncode, program.stdin, program.stderr, program.stdout.closed)
program.stdout.close()
print(program.stdout.closed)
attempt(program.stdout.read)

program = Popen("printf 'a\\r\\nb\\nc\\n'; exit 3", shell=True, stdout=PIPE)
print(list(program.stdout), program.wait())
program = Popen("printf 'a\\r\\nb\\nc\\303\\251\\n'; exit 3", shell=True, stdout=PIPE, text=True)
print([line.rstrip("\n") for line in program.stdout], program.wait())
program = Popen("printf 'a\\r\\nb\\303'", shell=True, stdout=PIPE, text=True, errors="replace")
print(program.stdout.readlines(), program.wait())

# A conversation, where each answer comes before the next question.
with Popen(["cat"], stdin=PIPE, stdout=PIPE, text=True) as cat:
    for index in range(3):
        print(cat.stdin.write(f"question {index}\n"), end=" ")
        cat.stdin.flush()
        print(cat.stdout.readline().strip())
print(cat.returncode, cat.stdin.closed, cat.stdout.closed)
with Popen(["cat"], stdin=PIPE, stdout=PIPE, text=True, bufsize=1) as cat:
    cat.stdin.write("by the line\n")
    print(cat.stdout.readline().strip())
    print("last", file=cat.stdin)
    cat.stdin.close()
    print(next(cat.stdout), cat.stdout.read() == "")
with Popen(["cat"], stdin=PIPE, stdout=PIPE) as cat:
    print(cat.stdin.write(b"bytes\x00\xff"))
    cat.stdin.close()
    print(cat.stdout.read(3), cat.stdout.read(100))

# communicate().
program = Popen(["cat"], stdin=PIPE, stdout=PIPE, stderr=PIPE, text=True)
print(program.communicate("hello\n"), program.returncode, program.stdout.closed)
print(Popen("echo out; echo err >&2", shell=True, stdout=PIPE, stderr=STDOUT).communicate())
print(Popen("echo out; echo err >&2; exit 4", shell=True, stdout=DEVNULL, stderr=PIPE).communicate())
print(Popen("read a; echo got $a", shell=True, stdin=PIPE, stdout=PIPE).communicate(b"it"))
print(Popen("exec 0<&-; echo closed", shell=True, stdin=PIPE, stdout=PIPE).communicate(b"x" * 300_000))
large = b"0123456789abcdef" * 40_000
print(Popen(["cat"], stdin=PIPE, stdout=PIPE, stderr=PIPE).communicate(large) == (large, b""))
print(Popen("head -c 200000 /dev/zero; head -c 200000 /dev/zero >&2", shell=True, stdout=PIPE, stderr=PIPE).communicate()
      == (bytes(200_000), bytes(200_000)))
program = Popen(["cat"], stdin=PIPE, stdout=PIPE, text=True)
program.stdin.write("before ")
print(program.communicate("after"))
program = Popen("echo first; echo second", shell=True, stdout=PIPE, text=True)
print(repr(program.stdout.readline()), program.communicate())

# Time that runs out.
start = time.monotonic()
program = Popen("echo early; exec sleep 20", shell=True, stdout=PIPE, stderr=PIPE, text=True)
try:
    program.communicate(timeout=0.2)
except subprocess.TimeoutExpired as error:
    print(error, error.stdout, error.output, error.stderr, error.timeout)
program.kill()
print(program.communicate(), program.returncode)
program = Popen(["sleep", "20"])
attempt(lambda: program.wait(timeout=0.05))
program.kill()
for options in ({"capture_output": True}, {"capture_output": True, "text": True}, {"stdout": PIPE}, {}):
    try:
        subprocess.run("printf 'some output'; exec sleep 20", shell=True, timeout=0.2, **options)
    except subprocess.TimeoutExpired as error:
        print(error, error.stdout, error.stderr)
print(subprocess.run(["true"], timeout=20).returncode, subprocess.run(["cat"], input=b"in", capture_output=True, timeout=9))
print(time.monotonic() - start < 15)
program = Popen(["sleep", "20"], stdin=PIPE)
print(program.poll())
program.terminate()
print(program.wait(5), program.poll())

# Output that is no UTF-8.
print(subprocess.run("printf 'a\\377b'", shell=True, capture_output=True, errors="replace").stdout)
print(subprocess.check_output("printf 'a\\377b'", shell=True, text=True, errors="ignore"))

# os.popen and os.wait4.
print(os.popen("echo popen; echo again").read().split())
print([line for line in os.popen("echo popen; echo again")])
with os.popen("exit 3") as pipe:
    print(repr(pipe.read()))
print(os.popen("exit 3").close(), os.popen("true").close(), os.popen("kill -9 $$").close())
print(os.popen("echo line; echo rest").readlines())
program = Popen(["sh", "-c", "exit 5"])
pid, status, used = os.wait4(program.pid, 0)
print(pid == program.pid, status, used.ru_maxrss > 0, program.wait())


def broken():
    program = Popen(["true"], stdin=PIPE)
    program.wait()
    program.stdin.write(b"nobody reads this")
    try:
        program.stdin.flush()
    except BrokenPipeError as error:
        print(repr(error), error.errno, error.filename)
    program.stdin.close()


attempt(broken)

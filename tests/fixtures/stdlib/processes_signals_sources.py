import ast
import os
import signal
import subprocess
import sys
import tempfile

print(signal.SIGTERM, repr(signal.SIGTERM), signal.SIGKILL.name, signal.SIGINT.value, signal.SIGINT + 1)
print(signal.SIGTERM == 15, isinstance(signal.SIGHUP, int), f"{signal.SIGUSR1:>4}", {signal.SIGPIPE: 1}[13])

with tempfile.TemporaryDirectory() as directory:
    path = os.path.join(directory, "log")
    with open(path, "w") as log:
        program = subprocess.Popen(
            ["sh", "-c", "echo out; echo err >&2; exit 3"],
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
    print(program.pid > 0, program.returncode, program.args, program.stdout)
    print(program.wait(), program.returncode, program.poll(), program.wait(timeout=1))
    print(open(path).read())

    source = os.path.join(directory, "made.py")
    with open(source, "w") as file:
        file.write("import os\n\ndef f(x):\n    return x + 1\n")
    ast.parse(open(source).read())
    compile(open(source).read(), source, "exec")
    with open(source, "w") as file:
        file.write("from os.path import *\nasync def g():\n    await h()\n")
    ast.parse(open(source).read(), filename=source)
    compile(open(source).read(), source, "exec")
    print("both valid")

sleeper = subprocess.Popen(["sleep", "30"])
print(sleeper.poll(), sleeper.returncode)
try:
    sleeper.wait(timeout=0.02)
except subprocess.TimeoutExpired as error:
    print(error)
sleeper.send_signal(signal.SIGTERM)
print(sleeper.wait(), sleeper.returncode == -signal.SIGTERM)
sleeper.kill()

with subprocess.Popen("exit 4", shell=True, cwd="/") as shell:
    print(shell.communicate())
print(shell.returncode)

other = subprocess.Popen(["sleep", "30"], start_new_session=True)
os.kill(other.pid, signal.SIGKILL)
print(other.wait())
try:
    subprocess.Popen(["/no/such/program"])
except FileNotFoundError as error:
    print(error)

sys.stdout.flush()
subprocess.run(["echo", "to stderr"], stdout=sys.stderr, check=True)
subprocess.run("echo to stdout >&2", shell=True, stderr=sys.stdout, check=True)

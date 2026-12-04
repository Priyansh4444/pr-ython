"""Microbenchmark trusted, synthetic scripts. Not an execution service."""
import contextlib
import io
import json
import os
import pathlib
import random
import socket
import statistics
import subprocess
import sys
import tempfile
import time


def run_code(code):
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        exec(code, {"__name__": "__main__"})
    return buf.getvalue().encode()


def handle(sock, mode):
    cache = {}
    with sock:
        while packet := sock.recv(65536):
            if mode == "cached":
                if packet not in cache:
                    cache[packet] = compile(packet, "<stdin>", "exec")
                output = run_code(cache[packet])
            elif mode == "warm":
                output = run_code(compile(packet, "<stdin>", "exec"))
            else:
                read, write = os.pipe()
                pid = os.fork()
                if pid == 0:
                    os.close(read)
                    try:
                        os.write(write, run_code(compile(packet, "<stdin>", "exec")))
                    except BaseException:
                        os._exit(1)
                    os._exit(0)
                os.close(write)
                with os.fdopen(read, "rb") as pipe:
                    output = pipe.read()
                assert os.waitpid(pid, 0)[1] == 0
            sock.sendall(b"\0" + output)


def service(mode):
    client, worker = socket.socketpair(type=socket.SOCK_SEQPACKET)
    pid = os.fork()
    if pid == 0:
        client.close()
        handle(worker, mode)
        os._exit(0)
    worker.close()
    return client, pid


def exercise(client, code):
    client.sendall(code)
    return client.recv(65536)[1:]


def main():
    env = dict(os.environ)
    for key in list(env):
        if key.startswith("PYTHON"):
            env.pop(key)
    executable = sys.executable
    modes = ("fresh", "no-site", "warm", "cached", "prefork")
    rng = random.Random(7102)
    with tempfile.TemporaryDirectory(prefix="ffpy-input-") as folder:
        root = pathlib.Path(folder)
        path = root / "data.json"
        target = root / "rewrite.txt"
        path.write_text(json.dumps([{"path": f" a_{i}.txt ", "n": i % 17} for i in range(200)]))
        target.write_text("status=old\n" * 50)
        samples = {
            "print": "print('ok')",
            "pathlib read + rewrite": f"""
from pathlib import Path
p = Path({str(target)!r})
data = p.read_text()
p.write_text(data.replace('old', 'old'))
print(len(data))
""",
            "pathlib + json": f"""
from pathlib import Path
import json
data = json.loads(Path({str(path)!r}).read_text())
print(json.dumps([row['path'].strip() for row in data if row['n'] < 3]))
""",
            "integer loop": """
total = 0
for i in range(100_000):
    total += (i * 7) % 19
print(total)
""",
        }
        services = {mode: service(mode) for mode in ("warm", "cached", "prefork")}

        def run(mode, code):
            if mode in services:
                return exercise(services[mode][0], code)
            args = [executable] + (["-S"] if mode == "no-site" else []) + ["-"]
            return subprocess.run(args, input=code, stdout=subprocess.PIPE, check=True, env=env).stdout

        try:
            print(sys.version, flush=True)
            print("sample,mode,median_ms,p95_ms,launches", flush=True)
            for name, text in samples.items():
                code = text.encode()
                expected = run("fresh", code)
                for _ in range(4):
                    for mode in modes:
                        assert run(mode, code) == expected
                results = {mode: [] for mode in modes}
                for _ in range(80):
                    for mode in rng.sample(modes, len(modes)):
                        start = time.perf_counter_ns()
                        output = run(mode, code)
                        results[mode].append((time.perf_counter_ns() - start) / 1e6)
                        assert output == expected
                for mode, timings in results.items():
                    print(f"{name},{mode},{statistics.median(timings):.4f},{sorted(timings)[75]:.4f},{len(timings)}", flush=True)
        finally:
            for client, _ in services.values():
                client.close()
            for _, pid in services.values():
                os.waitpid(pid, 0)

if __name__ == "__main__":
    main()

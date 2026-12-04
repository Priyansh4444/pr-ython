"""Measure one-shot already-started workers and interpreter JIT costs."""
import os
import pathlib
import random
import socket
import statistics
import subprocess
import sys
import tempfile
import time
from bench import run_code


def ready_worker(jit=False):
    a, b = socket.socketpair(type=socket.SOCK_SEQPACKET)
    t0 = time.perf_counter_ns()
    if jit:
        executable = sys.executable
        os.set_inheritable(b.fileno(), True)
        p = subprocess.Popen([executable, __file__, "--work", str(b.fileno())],
                             pass_fds=(b.fileno(),), env=dict(os.environ, PYTHON_JIT="1"))
    else:
        p = os.fork()
        if p == 0:
            a.close()
            work(b)
    b.close()
    assert a.recv(1) == b"R"
    return a, p, (time.perf_counter_ns() - t0) / 1e6


def work(sock):
    sock.sendall(b"R")
    source = sock.recv(65536)
    output = run_code(compile(source, "<stdin>", "exec"))
    sock.sendall(b"\0" + output)
    os._exit(0)


def main():
    rng = random.Random(7102)
    if len(sys.argv) > 1:
        work(socket.socket(fileno=int(sys.argv[2])))
        return
    with tempfile.TemporaryDirectory() as directory:
        source = pathlib.Path(directory) / "data.json"
        source.write_text('["red","blue","green"]')
        samples = {
            "file_json": f"from pathlib import Path\nimport json\nprint(json.loads(Path({str(source)!r}).read_text())[0])".encode(),
            "loop_100k": b"total=0\nfor i in range(100000): total += (i * 7) % 19\nprint(total)",
            "loop_10m": b"total=0\nfor i in range(10000000): total += (i * 7) % 19\nprint(total)",
        }
        for name, code in samples.items():
            samples = 16 if name == "loop_10m" else 50
            expected = subprocess.check_output([sys.executable, "-"], input=code)
            results = {mode: [] for mode in ("fresh", "fresh_jit", "ready", "ready_jit")}
            for _ in range(samples):
                for mode in rng.sample(list(results), len(results)):
                    if mode.startswith("fresh"):
                        env = dict(os.environ, PYTHON_JIT=str(int(mode.endswith("_jit"))))
                        t0 = time.perf_counter_ns()
                        actual = subprocess.check_output([sys.executable, "-"], input=code, env=env)
                        entry = ((time.perf_counter_ns() - t0) / 1e6, 0)
                    else:
                        sock, process, startup = ready_worker(mode.endswith("_jit"))
                        with sock:
                            t0 = time.perf_counter_ns()
                            sock.sendall(code)
                            actual = sock.recv(65536)[1:]
                            if isinstance(process, subprocess.Popen):
                                assert process.wait() == 0
                            else:
                                assert os.waitpid(process, 0)[1] == 0
                            entry = ((time.perf_counter_ns() - t0) / 1e6, startup)
                    assert actual == expected
                    results[mode].append(entry)
            for mode, rows in results.items():
                durations, startups = zip(*rows)
                print(name, mode, round(statistics.median(durations), 4), round(statistics.median(startups), 4), len(rows), flush=True)


if __name__ == "__main__":
    main()

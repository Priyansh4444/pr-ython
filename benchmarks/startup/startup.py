# Startup comparison. Run it with pr-ython itself:
#   pr-ython benchmarks/startup/startup.py [BUN] [PR_YTHON]
import subprocess
import statistics
import sys
import time

bun = sys.argv[1] if len(sys.argv) > 1 else "bun"
prython = sys.argv[2] if len(sys.argv) > 2 else "target/static/release/pr-ython"
cases = [
    ("pr-ython print", [prython, "-c", "print(1)"]),
    ("bun print", [bun, "-e", "console.log(1)"]),
    ("python3 print", ["python3", "-c", "print(1)"]),
    ("pr-ython json", [prython, "-c", 'import json; print(json.dumps({"a": [1, 2, 3]}))']),
    ("bun json", [bun, "-e", "console.log(JSON.stringify({a: [1, 2, 3]}))"]),
    ("python3 json", ["python3", "-c", 'import json; print(json.dumps({"a": [1, 2, 3]}))']),
]
for name, cmd in cases:
    for _ in range(10):
        subprocess.run(cmd, stdout=subprocess.DEVNULL)
    samples = []
    for _ in range(100):
        start = time.perf_counter()
        subprocess.run(cmd, stdout=subprocess.DEVNULL)
        samples.append((time.perf_counter() - start) * 1000)
    print(f"{name:16} median {statistics.median(samples):6.2f} ms")

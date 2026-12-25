#!/usr/bin/env python3
"""Compare CPython and Blood (and Rust) on every line of parity/lines.txt, each a program of its own.
`;;` stands for a newline. Usage: parity/lines.py [FILE]"""
import subprocess, sys, collections
sys.argv, given = sys.argv[:1], sys.argv[1:]
import importlib.util, pathlib
HERE = pathlib.Path(__file__).resolve().parent
src = (HERE / "run.py").read_text().replace("sys.exit(main())", "")
run = {"__file__": str(HERE / "run.py")}; exec(compile(src, "run.py", "exec"), run)
def go(cmd):
    r = subprocess.run(cmd, capture_output=True, env=run["ENV"], input=b"", timeout=60)
    return r.stdout, r.stderr, r.returncode
totals = {"blood": collections.Counter(), "rust": collections.Counter()}
for line in (pathlib.Path(given[0]) if given else HERE / "lines.txt").read_text().splitlines():
    if not line.strip() or line.startswith("#"): continue
    code = line.replace(";;", "\n")
    ref = go([run["PYTHON"], "-c", code])
    for name, binary in (("blood", run["BLOOD"]), ("rust", run["RUST"])):
        got = go([binary, "--native", "-c", code])
        v = run["verdict"](ref, got, name)
        totals[name][v] += 1
        if v == "mismatch": print(f"MISMATCH {name}: {line}\n    cpython {ref}\n    {name:7} {got}")
        elif v == "unsupported" and name == "blood" and ref[2] == 0: print(f"unsupported: {line}\n    {got[1].decode().strip()[33:]}")
for n, t in totals.items(): print(n, dict(t))

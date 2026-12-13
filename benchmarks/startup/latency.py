"""Linux x86-64 fresh-launch measurements, with a write-only ELF control."""

import argparse
import csv
import os
import random
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def trials(root, before, after, reference):
    commands = {
        "literal": ["-c", "print('ok')"],
        "math": ["-c", "a = 6; print(a * 7)"],
        "file": ["sample.py", "42"],
        "json": ["-c", "import json; print(json.loads('[3, 1, 4]')[2])"],
    }
    (root / "sample.py").write_text("import sys\nprint(int(sys.argv[1]) + 1)\n")
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON", "FASTPYTHON_"))
        and k not in ("VIRTUAL_ENV", "CONDA_PREFIX", "BASH_ENV")
    }
    # Place the reference interpreter after the shim. The unused tail models
    # an agent with several language toolchains on PATH.
    path = [reference.parent, "/usr/bin", "/bin"]
    path.extend(root / f"tool-{i}" for i in range(20))
    env["PATH"] = os.pathsep.join(map(str, path))
    yield "literal", "write_only", [root / "write"], env, b"ok\n"
    for engine, target in [("before", before), ("after", after)]:
        directory = root / engine
        directory.mkdir()
        shim = directory / "python3"
        shim.symlink_to(target)
        active = env | {"PATH": str(directory) + os.pathsep + env["PATH"]}
        for label, args in commands.items():
            expected = subprocess.check_output([reference, *args], cwd=root, env=env)
            yield label, engine, [shim, *args], active, expected
    yield "literal", "cpython", [reference, *commands["literal"]], env, b"ok\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=401)
    parser.add_argument("--cpu", type=int, default=2)
    parser.add_argument("--skip-cpython-timing", action="store_true")
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or args.rounds < 1:
        parser.error("run under CPython with a positive number of rounds")
    os.sched_setaffinity(0, {args.cpu})
    rng = random.Random(4407)
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        meter = root / "meter"
        subprocess.run(["cc", "-O2", HERE / "first-output.c", "-o", meter], check=True)
        subprocess.run(
            [
                "cc",
                "-nostdlib",
                "-static",
                HERE.parent / "kernel/write.S",
                "-o",
                root / "write",
            ],
            check=True,
        )
        cases = list(
            trials(
                root, args.before.resolve(), args.after.resolve(), Path(sys.executable)
            )
        )
        for label, engine, cmd, env, expected in cases:
            result = subprocess.run(
                cmd, cwd=root, env=env, capture_output=True, check=True
            )
            if result.stdout != expected or result.stderr:
                raise ValueError(f"unexpected result for {engine} {label}: {result!r}")
            if engine in ("before", "after"):
                native = subprocess.run(
                    [cmd[0], "--native", *cmd[1:]],
                    cwd=root,
                    env=env | {"PATH": ""},
                    capture_output=True,
                    check=True,
                )
                if native.stdout != expected or native.stderr:
                    raise ValueError(f"unexpected native result for {engine} {label}")
        if args.skip_cpython_timing:
            cases = [case for case in cases if case[1] != "cpython"]
        writer = csv.writer(sys.stdout, lineterminator="\n")
        writer.writerow(
            ["round", "workload", "engine", "first_ns", "wall_ns", "minor_faults"]
        )
        for index in range(-10, args.rounds):
            rng.shuffle(cases)
            for label, engine, cmd, env, _ in cases:
                data = subprocess.check_output([meter, *cmd], cwd=root, env=env)
                first, elapsed, faults = map(int, data.split())
                if not 0 < first <= elapsed:
                    raise ValueError(f"invalid timing for {engine} {label}")
                if index >= 0:
                    writer.writerow([index, label, engine, first, elapsed, faults])


if __name__ == "__main__":
    main()

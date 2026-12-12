"""Time the generated file corpus in automatic mode and verify both execution paths."""

import argparse
import csv
import os
import random
import resource
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--count", type=int, default=1000)
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or min(args.count, args.rounds) < 1:
        parser.error("use CPython with positive counts")
    rng = random.Random(431)
    tool = Path(__file__).resolve().parents[2] / "tools" / "fuzz.py"
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON_", "FASTPYTHON_"))
        and k not in ("VIRTUAL_ENV", "CONDA_PREFIX")
    }
    env["PATH"] = str(Path(sys.executable).parent) + ":/usr/bin:/bin"
    engines = {
        "before": [str(args.before.resolve()), "--as", "python3"],
        "after": [str(args.after.resolve()), "--as", "python3"],
        "cpython": [sys.executable],
    }
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        [
            "script",
            "round",
            "before_native",
            "after_native",
            "before_ns",
            "after_ns",
            "cpython_ns",
        ]
    )
    resource.setrlimit(resource.RLIMIT_AS, (2**31, 2**31))
    with tempfile.TemporaryDirectory() as tmp:
        subprocess.run(
            [
                sys.executable,
                tool,
                tmp,
                "--seed",
                str(args.seed),
                "--count",
                str(args.count),
            ],
            check=True,
        )
        paths = sorted(Path(tmp).glob("*.py"))
        if len(paths) != args.count:
            raise RuntimeError("incomplete corpus")
        for index in range(args.rounds):
            rng.shuffle(paths)
            for path in paths:
                order = list(engines)
                rng.shuffle(order)
                times = {}
                outputs = {}
                for engine in order:
                    cmd = [*engines[engine], path]
                    start = time.perf_counter_ns()
                    run = subprocess.run(
                        cmd, check=False, capture_output=True, env=env, timeout=45
                    )
                    times[engine] = time.perf_counter_ns() - start
                    outputs[engine] = (run.returncode, run.stdout, run.stderr)
                if len(set(outputs.values())) != 1:
                    raise ValueError(f"automatic execution differed for {path.name}")
                # Never count a handoff as native, including when both programs fail.
                native = []
                for engine in ("before", "after"):
                    cmd = [engines[engine][0], "--native", path]
                    run = subprocess.run(
                        cmd,
                        check=False,
                        capture_output=True,
                        env=env | {"PATH": ""},
                        timeout=45,
                    )
                    declined = run.stderr.startswith(b"error[PRY006]")
                    if declined and run.stdout:
                        raise ValueError(
                            f"partial output from {engine} for {path.name}"
                        )
                    if (
                        not declined
                        and (run.returncode, run.stdout, run.stderr)
                        != outputs["cpython"]
                    ):
                        raise ValueError(
                            f"native execution differed for {engine} on {path.name}"
                        )
                    native.append(int(not declined))
                writer.writerow(
                    [path.name, index, *native, *(times[k] for k in engines)]
                )


if __name__ == "__main__":
    main()

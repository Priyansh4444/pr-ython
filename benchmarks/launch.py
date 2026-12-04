"""Measure launch, execution and cleanup on deterministic sample scripts."""
import argparse
import csv
import os
import random
import shutil
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LITERAL = ["-c", "print('ok')"]
JSON = ["-c", "import json; print(json.dumps([1, 2]))"]
FILE_JSON = ["-", "records.json"]
FILE_JSON_STDIN = b"""
from pathlib import Path
import json
import sys
rows = json.loads(Path(sys.argv[1]).read_text())
print(sum(row["value"] for row in rows if row["enabled"]))
"""
REWRITE = ["-", "sample.txt"]
REWRITE_STDIN = b"""
from pathlib import Path
import sys
p = Path(sys.argv[1])
print(p.read_text().replace("old", "new").count("new"))
"""


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--static", type=Path, default=ROOT / "target/static/release/pr-ython")
    parser.add_argument("--output", type=Path, default=ROOT / "benchmarks/launch.csv")
    opts = parser.parse_args()
    if opts.cpu is not None:
        os.sched_setaffinity(0, {opts.cpu})
    py = shutil.which("python")
    if not py:
        parser.error("CPython named python is required on PATH")
    dynamic = ROOT / "target/release/pr-ython"
    static = opts.static.resolve()
    env = {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("PYTHON", "PR_YTHON"))
        and key not in {"VIRTUAL_ENV", "CONDA_PREFIX", "FASTPYTHON_DISABLE", "BASH_ENV"}
    }
    env["PATH"] = f"{static.parent}:{env['PATH']}"
    alias = ROOT / "shell/pr-ython.bash"
    bash = ["/usr/bin/bash", "--noprofile", "--norc", "-O", "expand_aliases", "-c"]

    with tempfile.TemporaryDirectory(prefix="pr-ython-bench-") as folder:
        work = Path(folder)
        import json

        data = [{"value": i, "enabled": i % 2 == 0} for i in range(200)]
        (work / "records.json").write_text(json.dumps(data), encoding="utf-8")
        (work / "sample.txt").write_text("old content\n" * 512, encoding="utf-8")
        trials = []
        for label, argv, stdin in [
            ("literal", LITERAL, None),
            ("inline_json", JSON, None),
            ("stdin_json", FILE_JSON, FILE_JSON_STDIN),
            ("stdin_text", REWRITE, REWRITE_STDIN),
        ]:
            direct = [py, *argv]
            capture = dict(input=stdin, capture_output=True, env=env, cwd=work, check=True)
            expected = subprocess.run(direct, **capture).stdout
            modes = {
                "cpython": direct,
                "cpython_no_site": [py, "-S", *argv],
                "pr_ython_dynamic": [dynamic, *argv],
                "pr_ython_static": [static, *argv],
                "bash_direct": [*bash, 'command python "$@"', "pr-ython-benchmark", *argv],
                "bash_alias_routed": [
                    *bash, 'source "$1"\nshift\npython "$@"', "pr-ython-benchmark", alias, *argv,
                ],
            }
            for variant, command in modes.items():
                result = subprocess.run(command, **capture)
                assert not result.stderr and result.stdout == expected, (label, variant, result)
                trials.append((label, variant, command, stdin))
        trials.append(("process_floor", "true", ["/usr/bin/true"], None))
        rng = random.Random(42)
        timings = {}
        with opts.output.open("w", newline="", encoding="utf-8") as handle:
            writer = csv.writer(handle)
            writer.writerow(["sample", "workload", "runtime", "wall_ns"])
            for i in range(-5, opts.samples):
                rng.shuffle(trials)
                for label, variant, command, stdin in trials:
                    start = time.perf_counter_ns()
                    subprocess.run(command, cwd=work, input=stdin, stdout=subprocess.DEVNULL,
                                   stderr=subprocess.DEVNULL, env=env, check=True)
                    elapsed = time.perf_counter_ns() - start
                    if i >= 0:
                        writer.writerow([i, label, variant, elapsed])
                        timings.setdefault((label, variant), []).append(elapsed / 1e6)
    for (label, variant), samples in sorted(timings.items()):
        p95 = statistics.quantiles(samples, n=20, method="inclusive")[-1] if len(samples) > 1 else samples[0]
        print(f"{label:16} {variant:18} p50 {statistics.median(samples):7.3f} ms  p95 {p95:7.3f} ms")


if __name__ == "__main__":
    run()

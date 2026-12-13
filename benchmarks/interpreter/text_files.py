"""Exercise different key distributions, Unicode transformations and loop exits."""

import argparse
import csv
import os
import random
import sys
import tempfile
from pathlib import Path

from agent_files import run


def cases():
    rng = random.Random(7701)
    for n in (1, 16, 4096, 80000):
        keys = [f"service/{i % n}" for i in range(80000)]
        rng.shuffle(keys)
        yield (
            f"keys_{n}",
            "\n".join(keys),
            """
keys = text.splitlines()
counts = {}
for key in keys:
    counts[key] = counts.get(key, 0) + 1
print(len(counts), sum(counts.values()), counts[keys[-1]])
""",
        )
    text = "".join(f" SVC{i % 13} :: Straße Ω /tag-{i} \n" for i in range(60000))
    for name, expr in [
        ("trim_upper", "x.strip().upper() for x in rows"),
        ("tail", 'x.rsplit("/", 1)[1] for x in rows'),
        ("filtered", 'x.lower() for x in rows if "SVC9" in x'),
        ("trim", "x.strip() for x in rows"),
        ("prefix", 'x.lower() for x in rows if x.startswith(" SVC")'),
    ]:
        yield (
            name,
            text,
            f"""
rows = text.splitlines()
values = [{expr}]
print(len(values), values[::2000])
""",
        )
    for name, stmt in [
        ("first", "break"),
        ("retain", "out.append(line)"),
        ("scan", "n += len(line)"),
    ]:
        yield (
            name,
            text,
            f"""
n = 0
out = []
for line in text.splitlines():
    {stmt}
print(len(out), line, n)
""",
        )
    for name, adjustment in [("weighted", "+ weight"), ("subtract", "- 1")]:
        yield (
            name,
            text,
            f"""
keys = text.splitlines()
counts = {{}}
weight = 2
for line in keys:
    tag = line.split(":", 1)[0]
    counts[tag] = counts.get(tag, 0) {adjustment}
print(sorted(counts.items()))
""",
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--rounds", type=int, default=15)
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or args.rounds < 1:
        parser.error("use CPython and at least one timed round")
    engines = {
        "cpython": [sys.executable],
        "before": [str(args.before.resolve()), "--as", "python3"],
        "after": [str(args.after.resolve()), "--as", "python3"],
    }
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("PYTHON", "PR_YTHON_", "FASTPYTHON_"))
        and k not in ("VIRTUAL_ENV", "CONDA_PREFIX")
    }
    env["PATH"] = str(Path(sys.executable).parent) + ":/usr/bin:/bin"
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["workload", "round", "engine", "native", "wall_ns"])
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        for name, text, code in cases():
            (root / "records.txt").write_text(text, encoding="utf-8")
            (root / f"{name}.py").write_text(
                'from pathlib import Path\ntext = Path("records.txt").read_text()\n'
                + code
            )
            run(root, name, engines, env, args.rounds, writer)


if __name__ == "__main__":
    main()

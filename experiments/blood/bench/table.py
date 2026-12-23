#!/usr/bin/env python3
"""A Markdown table of bench/results.csv in millions of cycles, with geometric means of blood against the others."""
import collections, csv, math, pathlib
d = collections.defaultdict(dict)
for r in csv.DictReader(open(pathlib.Path(__file__).with_name("results.csv"))): d[r["program"]][r["runtime"]] = r
NAMES = ["cpython", "rust-jit", "rust-nojit", "blood"]
print("| program | " + " | ".join(NAMES) + " | blood / rust-nojit | the same in instructions |\n|---|" + "---:|" * 6)
ratios = collections.defaultdict(list)
for program, x in d.items():
    c, i = ([int(x[n][what]) / 1e6 for n in NAMES] for what in ("cycles", "instructions"))
    print(f"| {program} | " + " | ".join(f"{a:,.1f}" if a < 100 else f"{a:,.0f}" for a in c) + f" | {c[3] / c[2]:.2f} | {i[3] / i[2]:.2f} |")
    if program != "startup":
        for k, n in enumerate(NAMES[:3]): ratios[n].append((c[3] / c[k], i[3] / i[k]))
mean = lambda v: math.exp(sum(map(math.log, v)) / len(v))
for n, v in ratios.items(): print(f"\nblood / {n}: {mean([a for a, _ in v]):.2f} in cycles, {mean([b for _, b in v]):.2f} in instructions (geometric mean)", end="")
print()

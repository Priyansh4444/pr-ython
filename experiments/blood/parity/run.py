#!/usr/bin/env python3
"""Compare CPython with the Rust and the Blood runtime on every program of parity/programs.

Usage: parity/run.py [NAME-PART ...]    Writes parity/results.csv when run without arguments.
A program may start with `# argv: a b c`; NAME.in is its standard input."""
import csv, os, pathlib, subprocess, sys
HERE = pathlib.Path(__file__).resolve().parent
PYTHON = os.environ.get("CPYTHON", "python3")  # must be CPython 3.15, not the pr-ython shim
RUST = os.environ.get("PR_YTHON_BIN") or str(HERE.parents[2] / "target/release/pr-ython")
BLOOD = str(HERE.parent / "pryblood")
ENV = {"PATH": "/usr/bin:/bin", "HOME": os.environ["HOME"], "LC_ALL": "C.UTF-8"} | {k: v for k, v in os.environ.items() if k.startswith("PRYBLOOD_")}

def run(command, program):
    first = program.read_text().split("\n", 1)[0]
    argv = first[7:].split() if first.startswith("# argv:") else []
    given = program.with_suffix(".in")
    data = given.read_bytes() if given.exists() else b""
    try:
        r = subprocess.run(command + [program.name] + argv, input=data, capture_output=True, cwd=program.parent, env=ENV, timeout=60)
        return r.stdout, r.stderr, r.returncode
    except subprocess.TimeoutExpired:
        return b"", b"timeout", "timeout"

def verdict(reference, result, runtime):
    out, err, code = result
    if (runtime == "blood" and code == 127 and err.startswith(b"error[PRY001]")) or (runtime == "rust" and code == 1 and err.startswith(b"error[PRY006]: not runnable")):
        return "unsupported"
    return "match" if result == reference else "mismatch"

def main():
    version = subprocess.run([PYTHON, "-VV"], capture_output=True, text=True).stdout.strip()
    assert version.startswith("Python 3.15"), version
    print("reference:", version)
    rows, totals = [], {"rust": {}, "blood": {}}
    programs = sorted((HERE / "programs").glob("*.py"))
    wanted = sys.argv[1:]
    for program in programs:
        if wanted and not any(w in program.stem for w in wanted): continue
        reference = run([PYTHON], program)
        row = {"program": program.stem, "cpython_exit": reference[2], "cpython_bytes": len(reference[0])}
        for name, binary in (("rust", RUST), ("blood", BLOOD)):
            result = run([binary, "--native"], program)
            v = verdict(reference, result, name)
            row[name] = v
            row[name + "_reason"] = result[1].decode(errors="replace").split("\n")[0].split("natively: ")[-1] if v == "unsupported" else ""
            totals[name][v] = totals[name].get(v, 0) + 1
            if v == "mismatch":
                a, b = (reference[0] + b"\n--stderr--\n" + reference[1]).split(b"\n"), (result[0] + b"\n--stderr--\n" + result[1]).split(b"\n")
                at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
                print(f"MISMATCH {name} {program.stem}: exit {reference[2]} / {result[2]}, line {at + 1}:\n  cpython {a[at:at+1]}\n  {name:7} {b[at:at+1]}")
        rows.append(row)
        if row["blood"] == "unsupported": print(f"unsupported {program.stem}: {row['blood_reason']}")
        if row["rust"] == "unsupported": print(f"rust unsupported {program.stem}: {row['rust_reason']}")
    for name, t in totals.items(): print(f"{name:6}", ", ".join(f"{k} {v}" for k, v in sorted(t.items())), f"of {len(rows)}")
    if not wanted:
        with open(HERE / "results.csv", "w", newline="") as f:
            w = csv.DictWriter(f, rows[0].keys()); w.writeheader(); w.writerows(rows)
    return any("mismatch" in (r["blood"],) for r in rows)
sys.exit(main())

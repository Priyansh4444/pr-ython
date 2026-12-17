"""Replay Python snippets from agent tool calls under CPython and pr-ython and compare them.

    python3 tools/corpus.py harvest            # collect -c and heredoc sources from local agent logs
    python3 tools/corpus.py replay [--limit N] # run each snippet in a sandbox and classify it
    python3 tools/corpus.py show HASH          # print a snippet and both interpreters' results
    python3 tools/corpus.py bench [--limit N]  # wall time and peak RSS of every snippet, both ways
    python3 tools/corpus.py reasons            # why the snippets pr-ython hands to CPython do not run natively

The corpus is private: it is written under $PR_YTHON_CORPUS (default ~/.cache/pr-ython/corpus)
and never belongs in the repository. Snippets run under bubblewrap with no network, a read-only
root, a private /tmp, a time limit and a 2 GiB address-space limit, in the directory the agent
ran them in when the logs record it (read-only like everything else), else in /tmp.
Agent snippets can allocate without bound, so run long replays in a memory-capped scope too:

    systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0 python3 tools/corpus.py replay

Each snippet runs twice under CPython (to spot nondeterministic programs), once through
pr-ython as a drop-in, and once with --native. A drop-in run must match CPython exactly; a
native run must match too unless pr-ython declines it with PRY006.

Most snippets that write files stop early on a read-only root. `replay --writable` lets them write
to a throwaway layer over /home and to /tmp, and compares what each run leaves there as well. It
is how to find programs that need CPython only after they have changed something, too late to hand
them off: "dropin-STUCK".
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORPUS = Path(os.environ.get("PR_YTHON_CORPUS", Path.home() / ".cache/pr-ython/corpus"))
TIMEOUT = 10
MEMORY = 2 << 30
WORKERS = max(1, (os.cpu_count() or 2) // 2)
MEASURE = ROOT / "target/measure"
UNSUPPORTED = b"error[PRY006]: not runnable natively"
STUCK = b"cannot continue natively after side effects"
WRITABLE = False
WRITES = re.compile(r"""open\(.*['"][wax]b?\+?b?['"]|write_(text|bytes)|mkdir|makedirs|unlink|os\.(remove|rename|replace)|shutil|\.save|to_csv""")


def reference_python():
    """The first python3 on PATH that is not a pr-ython launcher, such as install.sh's shims."""
    for entry in os.environ.get("PATH", "").split(os.pathsep):
        found = shutil.which("python3", path=entry)
        if found and Path(found).resolve().name != "pr-ython":
            return found
    sys.exit("no CPython python3 on PATH")


def path_without_launchers():
    """PATH without install.sh's shims, which the binary under test would take for CPython."""
    entries = os.environ["PATH"].split(os.pathsep)
    return os.pathsep.join(entry for entry in entries if Path(entry, "python3").resolve().name != "pr-ython")


CPYTHON = reference_python()
ENV = {"PATH": "/run/bin:" + path_without_launchers(), "HOME": "/tmp", "LANG": "C.UTF-8", "TZ": "UTC"}


def harvest():
    sys.path.insert(0, str(ROOT))
    import audit

    home = audit.HOME
    sources = [
        audit.transcript_calls(home / ".codex/sessions", "codex"),
        audit.transcript_calls(home / ".codex/archived_sessions", "codex"),
        audit.transcript_calls(home / ".claude/projects", "claude"),
        audit.t3_calls("state.sqlite"),
        audit.t3_calls("statev2.sqlite"),
        audit.opencode_calls(home / ".local/share/opencode/opencode.db"),
        audit.opencode_calls(home / ".local/share/opencode/opencode-next.db"),
        audit.transcript_calls(home / ".cursor/projects", "cursor"),
        audit.transcript_calls(home / ".pi/agent/sessions", "pi"),
        audit.provider_calls(home / ".gemini/tmp", "gemini"),
        audit.provider_calls(home / ".t3/userdata/providers", "antigravity"),
    ]
    (CORPUS / "src").mkdir(parents=True, exist_ok=True)
    meta = {}
    for calls in sources:
        for _, _, name, args in calls:
            for command in audit.commands(name, args):
                for mode, code in audit.invocations(command):
                    if code is None or mode not in ("inline", "stdin") or not code.strip():
                        continue
                    key = hashlib.sha256(code.encode()).hexdigest()[:16]
                    if key not in meta:
                        (CORPUS / "src" / f"{key}.py").write_text(code)
                        meta[key] = mode
    (CORPUS / "meta.json").write_text(json.dumps(meta))
    print(f"{len(meta)} snippets in {CORPUS}")
    harvest_cwds()


def leading_cd(command, cwd):
    """The directory a shell command runs Python in, after a leading `cd DIR &&` or `cd DIR;`."""
    import shlex
    try:
        words = shlex.split(command, posix=True)
    except ValueError:
        return cwd
    if len(words) >= 3 and words[0] == "cd" and words[2] in ("&&", ";"):
        target = os.path.expanduser(words[1])
        return os.path.normpath(os.path.join(cwd, target)) if cwd else target
    return cwd


def harvest_cwds():
    """Maps each snippet to the directory its tool call ran in, from Claude Code and Codex logs.

    Replays run there (read-only), so relative paths resolve as they did for the agent.
    """
    sys.path.insert(0, str(ROOT))
    import audit

    keys = set(json.loads((CORPUS / "meta.json").read_text()))
    found = {}

    def record(name, args, cwd):
        if not cwd:
            return
        if isinstance(args, dict) and isinstance(args.get("workdir"), str):
            cwd = args["workdir"]
        for command in audit.commands(name, args):
            for mode, code in audit.invocations(command):
                if code and mode in ("inline", "stdin"):
                    key = hashlib.sha256(code.encode()).hexdigest()[:16]
                    if key in keys:
                        found[key] = leading_cd(command, cwd)

    for path in sorted((Path.home() / ".claude/projects").rglob("*.jsonl")):
        for line in path.open("rb"):
            try:
                entry = json.loads(line)
            except (ValueError, UnicodeError):
                continue
            if entry.get("type") == "assistant":
                for block in entry.get("message", {}).get("content", []):
                    if isinstance(block, dict) and block.get("type") == "tool_use":
                        record(block.get("name"), block.get("input"), entry.get("cwd"))
    for root in (Path.home() / ".codex/sessions", Path.home() / ".codex/archived_sessions"):
        for path in sorted(root.rglob("*.jsonl")):
            cwd = None
            for line in path.open("rb"):
                try:
                    entry = json.loads(line)
                except (ValueError, UnicodeError):
                    continue
                payload = entry.get("payload") or {}
                if entry.get("type") in ("turn_context", "session_meta") and payload.get("cwd"):
                    cwd = payload["cwd"]
                elif entry.get("type") == "response_item" and payload.get("type") in ("function_call", "custom_tool_call", "local_shell_call"):
                    args = payload.get("arguments", payload.get("input"))
                    if isinstance(args, str) and args.startswith("{"):
                        try:
                            args = json.loads(args)
                        except ValueError:
                            pass
                    record(payload.get("name", payload["type"]), args, cwd)
    (CORPUS / "cwd.json").write_text(json.dumps(found, indent=1, sort_keys=True))
    print(f"{len(found)} of {len(keys)} snippets have a working directory")


def working_directory(key):
    """Where to replay `key`: its recorded directory if it still exists, else the private /tmp."""
    global CWDS
    if CWDS is None:
        path = CORPUS / "cwd.json"
        CWDS = json.loads(path.read_text()) if path.exists() else {}
    cwd = CWDS.get(key)
    return cwd if cwd and os.path.isdir(cwd) and not cwd.startswith(("/tmp", "/run")) else "/tmp"


CWDS = None


def written(root):
    """A digest of the files a run left under `root`."""
    digest = hashlib.sha256()
    for directory, names, files in os.walk(root):
        names[:] = sorted(name for name in names if name != "__pycache__")
        for name in sorted(files) + names:
            path = os.path.join(directory, name)
            mode = os.lstat(path).st_mode
            digest.update(f"{os.path.relpath(path, root)} {mode}\n".encode(errors="surrogateescape"))
            if stat.S_ISREG(mode) and os.access(path, os.R_OK):
                with open(path, "rb") as file:
                    digest.update(hashlib.file_digest(file, "sha256").digest())
            elif stat.S_ISLNK(mode):
                digest.update(os.readlink(path).encode(errors="surrogateescape"))
    return digest.hexdigest()


def sandbox(binary, argv, stdin, measure=False, cwd="/tmp"):
    if not WRITABLE:
        return sandboxed(["--tmpfs", "/tmp"], binary, argv, stdin, measure, cwd)
    layer = tempfile.mkdtemp(prefix="pr-ython-replay-")
    parts = {name: os.path.join(layer, name) for name in ("changed", "work", "tmp")}
    try:
        for part in parts.values():
            os.mkdir(part)
        mounts = ["--overlay-src", "/home", "--overlay", parts["changed"], parts["work"], "/home", "--bind", parts["tmp"], "/tmp"]
        result = sandboxed(mounts, binary, argv, stdin, measure, cwd)
        result["files"] = [written(parts["changed"]), written(parts["tmp"])]
        return result
    finally:
        for directory, names, _ in os.walk(layer):
            for name in names:
                if not os.path.islink(os.path.join(directory, name)):
                    os.chmod(os.path.join(directory, name), 0o700)
        shutil.rmtree(layer, ignore_errors=True)


def sandboxed(mounts, binary, argv, stdin, measure, cwd):
    # The address-space cap turns a runaway allocation into MemoryError instead of exhausting
    # the machine; see the module docstring for capping the whole replay.
    command = ["prlimit", f"--as={MEMORY}", "--",
        "bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
        *mounts, "--tmpfs", "/run", "--unshare-net", "--unshare-pid", "--unshare-ipc",
        "--die-with-parent", "--chdir", cwd, "--clearenv",
        *(arg for name, value in ENV.items() for arg in ("--setenv", name, value)),
    ]
    if binary != CPYTHON:
        # Nested `python3` calls go through pr-ython too, as they would on a real PATH.
        command += ["--ro-bind", binary, "/run/bin/python3"]
        binary = "/run/bin/python3"
    if measure:
        command += [str(MEASURE)]
    command += [binary, *argv]
    try:
        done = subprocess.run(command, input=stdin, capture_output=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return {"code": "timeout", "out": b"", "err": b""}
    return {"code": done.returncode, "out": done.stdout, "err": done.stderr}


def run(binary, mode, code, native=False, measure=False, cwd="/tmp"):
    flag = ["--native"] if native else []
    if mode == "inline":
        return sandbox(binary, [*flag, "-c", code], b"", measure, cwd)
    return sandbox(binary, [*flag, "-"], code.encode(), measure, cwd)


def measured(binary, mode, code, cwd):
    """Wall milliseconds and peak RSS in KiB of one run, or None if it timed out or failed to report."""
    result = run(binary, mode, code, measure=True, cwd=cwd)
    try:
        report = json.loads(result["err"].strip().rsplit(b"\n", 1)[-1])
    except (ValueError, IndexError):
        return None
    return report["ns"] / 1e6, report["rss_kb"]


def bench_one(key, mode, cpython, pr, rounds):
    code = (CORPUS / "src" / f"{key}.py").read_text()
    runs = {"cpython": [], "pr-ython": []}
    for _ in range(rounds):  # alternate, so drift affects both alike
        for name, binary in (("cpython", cpython), ("pr-ython", pr)):
            runs[name].append(measured(binary, mode, code, working_directory(key)))
    if any(r is None for rs in runs.values() for r in rs):
        return key, None
    best = {name: (min(r[0] for r in rs), max(r[1] for r in rs)) for name, rs in runs.items()}
    return key, {"cpython_ms": best["cpython"][0], "pr_ms": best["pr-ython"][0],
                 "cpython_kb": best["cpython"][1], "pr_kb": best["pr-ython"][1]}


def bench(opts):
    """Times every deterministic snippet as a drop-in. Pass --workers 1 for the least noise."""
    MEASURE.parent.mkdir(exist_ok=True)
    built = subprocess.run(["cc", "-O2", "-static", "-o", MEASURE, ROOT / "tools/measure.c"], capture_output=True)
    if built.returncode:  # no static libc: a dynamic build still starts small
        subprocess.run(["cc", "-O2", "-o", MEASURE, ROOT / "tools/measure.c"], check=True)
    meta = json.loads((CORPUS / "meta.json").read_text())
    results = json.loads((CORPUS / "results.json").read_text())
    keys = sorted(k for k, r in results.items() if r["dropin"] != "nondeterministic")
    keys = keys[: opts.limit] if opts.limit else keys
    pr = str(Path(opts.binary).resolve())
    rows = {}
    with concurrent.futures.ThreadPoolExecutor(opts.workers) as pool:
        jobs = [pool.submit(bench_one, key, meta[key], CPYTHON, pr, opts.rounds) for key in keys]
        for done, job in enumerate(concurrent.futures.as_completed(jobs), 1):
            key, row = job.result()
            if row:
                row["native"] = results[key]["dropin"] in ("native", "dropin-frames") and not results[key]["declined"]
                rows[key] = row
            if done % 500 == 0:
                print(f"  {done}/{len(keys)}", file=sys.stderr)
    (CORPUS / "bench.json").write_text(json.dumps(rows, indent=1, sort_keys=True))
    def summary(label, sel):
        if not sel:
            return
        med = lambda xs: sorted(xs)[len(xs) // 2]
        cpy, pr_ = sum(r["cpython_ms"] for r in sel), sum(r["pr_ms"] for r in sel)
        print(f"{label:9} n={len(sel):5}  total {cpy / 1e3:7.1f} s vs {pr_ / 1e3:7.1f} s ({cpy / pr_:4.1f}x)  "
              f"median {med([r['cpython_ms'] for r in sel]):6.1f} vs {med([r['pr_ms'] for r in sel]):6.1f} ms  "
              f"median speedup {med([r['cpython_ms'] / r['pr_ms'] for r in sel]):4.1f}x  "
              f"peak RSS median {med([r['cpython_kb'] for r in sel]) / 1024:5.1f} vs {med([r['pr_kb'] for r in sel]) / 1024:5.1f} MiB")
    all_rows = list(rows.values())
    summary("all", all_rows)
    summary("native", [r for r in all_rows if r["native"]])
    summary("handoff", [r for r in all_rows if not r["native"]])


def reasons(opts):
    """Tallies the first reason --native gives for each snippet pr-ython hands to CPython."""
    meta = json.loads((CORPUS / "meta.json").read_text())
    results = json.loads((CORPUS / "results.json").read_text())
    keys = sorted(k for k, r in results.items() if r["declined"])
    pr = str(Path(opts.binary).resolve())
    def reason(key):
        err = run(pr, meta[key], (CORPUS / "src" / f"{key}.py").read_text(), native=True, cwd=working_directory(key))["err"]
        for line in err.decode(errors="replace").splitlines():
            if "not runnable natively:" in line:
                return line.split("not runnable natively:", 1)[1].strip()
        return "timeout" if not err else "other"
    with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
        tally = Counter(pool.map(reason, keys))
    (CORPUS / "reasons.json").write_text(json.dumps(tally.most_common(), indent=1))
    for text, count in tally.most_common(opts.top):
        print(f"{count:6}  {text}")


def same(a, b):
    return all(a.get(part) == b.get(part) for part in ("code", "out", "err", "files"))


def severity(expected, got):
    """How far `got` is from `expected`: stdout or exit status first, then the error text."""
    if STUCK in got["err"]:
        return "STUCK"
    if any(expected.get(part) != got.get(part) for part in ("out", "code", "files")):
        return "WRONG"
    last = lambda r: r["err"].strip().rsplit(b"\n", 1)[-1]
    return "frames" if last(expected) == last(got) else "message"


def classify(key, mode, cpython, pr):
    code = (CORPUS / "src" / f"{key}.py").read_text()
    cwd = working_directory(key)
    first, second = run(cpython, mode, code, cwd=cwd), run(cpython, mode, code, cwd=cwd)
    if not same(first, second) or first["code"] == "timeout":
        return key, "nondeterministic", None, None
    dropin, native = run(pr, mode, code, cwd=cwd), run(pr, mode, code, native=True, cwd=cwd)
    declined = UNSUPPORTED in native["err"] or native["code"] == "timeout"
    result = "fallback" if declined else "native"
    if not same(first, dropin):
        result = f"dropin-{severity(first, dropin)}"
    if declined:
        strict = "unsupported" if native["code"] != "timeout" else "native-timeout"
    else:
        strict = "ok" if same(first, native) else f"native-{severity(first, native)}"
    return key, result, strict, declined


def replay(opts):
    meta = json.loads((CORPUS / "meta.json").read_text())
    keys = sorted(meta)
    if WRITABLE:  # The others cannot tell this replay from one on a read-only root.
        keys = [key for key in keys if WRITES.search((CORPUS / "src" / f"{key}.py").read_text())]
    keys = keys[: opts.limit] if opts.limit else keys
    cpython = CPYTHON
    pr = str(Path(opts.binary).resolve())
    results = {}
    with concurrent.futures.ThreadPoolExecutor(WORKERS) as pool:
        jobs = [pool.submit(classify, key, meta[key], cpython, pr) for key in keys]
        for done, job in enumerate(concurrent.futures.as_completed(jobs), 1):
            key, result, strict, declined = job.result()
            results[key] = {"dropin": result, "native": strict, "declined": declined}
            if done % 500 == 0:
                print(f"  {done}/{len(keys)}", file=sys.stderr)
    (CORPUS / ("results-writable.json" if WRITABLE else "results.json")).write_text(json.dumps(results, indent=1, sort_keys=True))
    print("drop-in:", dict(Counter(r["dropin"] for r in results.values()).most_common()))
    print("native: ", dict(Counter(r["native"] for r in results.values()).most_common()))
    order = ["dropin-WRONG", "dropin-STUCK"]
    wrong = sorted((k for k, r in results.items() if r["dropin"].startswith("dropin-")), key=lambda k: (results[k]["dropin"] not in order, k))
    print(f"{len(wrong)} drop-in differences:", " ".join(wrong[:40]))
    return 1 if any(results[k]["dropin"] in order for k in wrong) else 0


def show(opts):
    meta = json.loads((CORPUS / "meta.json").read_text())
    code = (CORPUS / "src" / f"{opts.key}.py").read_text()
    print(code, "\n" + "-" * 60)
    pr = str(Path(opts.binary).resolve())
    for label, binary, native in [("cpython", CPYTHON, False), ("pr-ython", pr, False), ("--native", pr, True)]:
        r = run(binary, meta[opts.key], code, native, cwd=working_directory(opts.key))
        print(f"[{label}] exit {r['code']}\n{r['out'].decode(errors='replace')}{r['err'].decode(errors='replace')}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("harvest")
    commands.add_parser("cwds")
    for name in ("replay", "show", "bench", "reasons"):
        sub = commands.add_parser(name)
        sub.add_argument("--binary", default=str(ROOT / "target/release/pr-ython"))
        if name in ("replay", "show"):
            sub.add_argument("--writable", action="store_true")
        if name in ("replay", "bench"):
            sub.add_argument("--limit", type=int)
        if name == "bench":
            sub.add_argument("--workers", type=int, default=4)
            sub.add_argument("--rounds", type=int, default=3)
        if name == "reasons":
            sub.add_argument("--top", type=int, default=40)
        if name == "show":
            sub.add_argument("key")
    opts = parser.parse_args()
    global WRITABLE
    WRITABLE = getattr(opts, "writable", False)
    if opts.command == "harvest":
        harvest()
    elif opts.command == "cwds":
        harvest_cwds()
    elif opts.command == "replay":
        sys.exit(replay(opts))
    elif opts.command == "bench":
        bench(opts)
    elif opts.command == "reasons":
        reasons(opts)
    else:
        show(opts)


if __name__ == "__main__":
    main()

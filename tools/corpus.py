"""Replay Python snippets from agent tool calls under CPython and pr-ython and compare them.

    python3 tools/corpus.py harvest            # collect -c and heredoc sources from local agent logs
    python3 tools/corpus.py replay [--limit N] # run each snippet in a sandbox and classify it
    python3 tools/corpus.py show HASH          # print a snippet and both interpreters' results

The corpus is private: it is written under $PR_YTHON_CORPUS (default ~/.cache/pr-ython/corpus)
and never belongs in the repository. Snippets run under bubblewrap with no network, a read-only
root, a private /tmp as the working directory, a time limit and a 2 GiB address-space limit.
Agent snippets can allocate without bound, so run long replays in a memory-capped scope too:

    systemd-run --user --scope -p MemoryMax=8G -p MemorySwapMax=0 python3 tools/corpus.py replay

Each snippet runs twice under CPython (to spot nondeterministic programs), once through
pr-ython as a drop-in, and once with --native. A drop-in run must match CPython exactly; a
native run must match too unless pr-ython declines it with PRY006.
"""
import argparse
import concurrent.futures
import hashlib
import json
import os
import shutil
import subprocess
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORPUS = Path(os.environ.get("PR_YTHON_CORPUS", Path.home() / ".cache/pr-ython/corpus"))
TIMEOUT = 10
MEMORY = 2 << 30
WORKERS = max(1, (os.cpu_count() or 2) // 2)
UNSUPPORTED = b"error[PRY006]: not runnable natively"


def reference_python():
    """The first python3 on PATH that is not a pr-ython launcher, such as install.sh's shims."""
    for entry in os.environ.get("PATH", "").split(os.pathsep):
        found = shutil.which("python3", path=entry)
        if found and Path(found).resolve().name != "pr-ython":
            return found
    sys.exit("no CPython python3 on PATH")


CPYTHON = reference_python()
ENV = {"PATH": "/run/bin:" + os.environ["PATH"], "HOME": "/tmp", "LANG": "C.UTF-8", "TZ": "UTC"}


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


def sandbox(binary, argv, stdin):
    # The address-space cap turns a runaway allocation into MemoryError instead of exhausting
    # the machine; see the module docstring for capping the whole replay.
    command = ["prlimit", f"--as={MEMORY}", "--",
        "bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc",
        "--tmpfs", "/tmp", "--tmpfs", "/run", "--unshare-net", "--unshare-pid", "--unshare-ipc",
        "--die-with-parent", "--chdir", "/tmp", "--clearenv",
        *(arg for name, value in ENV.items() for arg in ("--setenv", name, value)),
    ]
    if binary == CPYTHON:
        command += [binary, *argv]
    else:
        # Nested `python3` calls go through pr-ython too, as they would on a real PATH.
        command += ["--ro-bind", binary, "/run/bin/python3", "/run/bin/python3", *argv]
    try:
        done = subprocess.run(command, input=stdin, capture_output=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return {"code": "timeout", "out": b"", "err": b""}
    return {"code": done.returncode, "out": done.stdout, "err": done.stderr}


def run(binary, mode, code, native=False):
    flag = ["--native"] if native else []
    if mode == "inline":
        return sandbox(binary, [*flag, "-c", code], b"")
    return sandbox(binary, [*flag, "-"], code.encode())


def same(a, b):
    return a["code"] == b["code"] and a["out"] == b["out"] and a["err"] == b["err"]


def severity(expected, got):
    """How far `got` is from `expected`: stdout or exit status first, then the error text."""
    if expected["out"] != got["out"] or expected["code"] != got["code"]:
        return "WRONG"
    last = lambda r: r["err"].strip().rsplit(b"\n", 1)[-1]
    return "frames" if last(expected) == last(got) else "message"


def classify(key, mode, cpython, pr):
    code = (CORPUS / "src" / f"{key}.py").read_text()
    first, second = run(cpython, mode, code), run(cpython, mode, code)
    if not same(first, second) or first["code"] == "timeout":
        return key, "nondeterministic", None, None
    dropin, native = run(pr, mode, code), run(pr, mode, code, native=True)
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
    keys = sorted(meta)[: opts.limit] if opts.limit else sorted(meta)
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
    (CORPUS / "results.json").write_text(json.dumps(results, indent=1, sort_keys=True))
    print("drop-in:", dict(Counter(r["dropin"] for r in results.values()).most_common()))
    print("native: ", dict(Counter(r["native"] for r in results.values()).most_common()))
    wrong = sorted(k for k, r in results.items() if r["dropin"].startswith("dropin-"))
    print(f"{len(wrong)} drop-in differences:", " ".join(wrong[:40]))
    return 1 if any(results[k]["dropin"] == "dropin-WRONG" for k in wrong) else 0


def show(opts):
    meta = json.loads((CORPUS / "meta.json").read_text())
    code = (CORPUS / "src" / f"{opts.key}.py").read_text()
    print(code, "\n" + "-" * 60)
    pr = str(Path(opts.binary).resolve())
    for label, binary, native in [("cpython", CPYTHON, False), ("pr-ython", pr, False), ("--native", pr, True)]:
        r = run(binary, meta[opts.key], code, native)
        print(f"[{label}] exit {r['code']}\n{r['out'].decode(errors='replace')}{r['err'].decode(errors='replace')}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("harvest")
    for name in ("replay", "show"):
        sub = commands.add_parser(name)
        sub.add_argument("--binary", default=str(ROOT / "target/release/pr-ython"))
        if name == "replay":
            sub.add_argument("--limit", type=int)
        else:
            sub.add_argument("key")
    opts = parser.parse_args()
    if opts.command == "harvest":
        harvest()
    elif opts.command == "replay":
        sys.exit(replay(opts))
    else:
        show(opts)


if __name__ == "__main__":
    main()

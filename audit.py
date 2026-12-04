"""Export local tool metadata and static Python features without replaying history."""
import ast
import argparse
import csv
import json
import re
import shlex
import sqlite3
import warnings
from collections import Counter
from pathlib import Path

HOME = Path.home()
PYTHON = re.compile(r"(?<![\w./-])(?:[\w./~-]*/)?python(?:[23](?:\.\d+)*)?(?=[ \t]|$)")
HEREDOC = re.compile(r"<<(-?)\s*['\"]?(\w+)")
JS_COMMAND = re.compile(
    r"""\b(?:cmd|command|CommandLine)\s*:\s*("(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|`(?:\\.|[^`\\])*`)""",
    re.S,
)
MODES = ("stdin", "inline", "module", "script", "other")


def invocations(command):
    if not isinstance(command, str):
        return
    # Logs commonly wrap the original command in bash -lc.
    match = re.fullmatch(r"(?:\S*/)?(?:bash|sh|zsh)\s+-[il]*c\s+(.+)", command, re.S)
    if match:
        try:
            words = shlex.split(match[1])
            if len(words) == 1:
                command = words[0]
        except ValueError:
            pass
    lines = iter(command.splitlines(keepends=True))
    for line in lines:
        heredocs = list(HEREDOC.finditer(line))
        body = None
        for heredoc in heredocs:
            parts = []
            for part in lines:
                if heredoc[1]:
                    part = part.lstrip("\t")
                if part.rstrip("\r\n") == heredoc[2]:
                    break
                parts.append(part)
            else:
                continue
            if len(heredocs) == 1:
                body = "".join(parts)
        for match in PYTHON.finditer(line):
            prefix = line[:match.start()]
            if not re.fullmatch(
                r"(?:.*(?:&&|\|\||[;|]))?\s*"
                r"(?:(?:env|command|exec|time|uv run)\s+|\w+=[^\s]+\s+)*",
                prefix,
            ):
                continue
            rest = line[match.end():].strip()
            try:
                # shlex needs whitespace splitting to preserve paths and flags.
                lexer = shlex.shlex(rest, posix=True, punctuation_chars=True)
                lexer.whitespace_split = True
                lexer.commenters = ""
                args = list(lexer)
            except ValueError:
                continue
            while args and args[0] in {"-u", "-B", "-I", "-S", "-E", "-s", "-q"}:
                args.pop(0)
            first = args[0] if args else ""
            if first == "-c":
                yield "inline", args[1] if len(args) > 1 else None
            elif first == "-m":
                yield "module", None
            elif first in ("-", "<", "<<", "<<-") or (not first and heredocs):
                yield "stdin", body if first in ("<<", "<<-") or any(arg in ("<<", "<<-") for arg in args) else None
            elif first and not first.startswith("-") and first[0] not in "|<>&;":
                yield "script", None
            else:
                yield "other", None


def features(code):
    try:
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", SyntaxWarning)
            tree = ast.parse(code)
    except (SyntaxError, ValueError, RecursionError):
        return {"parse_failed"}
    found = {"syntax:" + type(node).__name__ for node in ast.walk(tree)}
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            found.update("import:" + alias.name.split(".")[0] for alias in node.names)
        elif isinstance(node, ast.ImportFrom) and node.module:
            found.add("import:" + node.module.split(".")[0])
        elif isinstance(node, ast.Call):
            func = node.func
            if isinstance(func, ast.Name):
                found.add("call:" + func.id)
            elif isinstance(func, ast.Attribute):
                found.add("method:" + func.attr)
    return found


def transcript_calls(root, source):
    for path in sorted(root.rglob("*.jsonl")):
        with path.open("rb") as lines:
            for number, line in enumerate(lines, 1):
                try:
                    entry = json.loads(line)
                except (ValueError, UnicodeError):
                    continue
                if source == "codex":
                    p = entry.get("payload", {})
                    if entry.get("type") != "response_item" or p.get("type") not in {
                        "function_call", "custom_tool_call", "web_search_call",
                        "local_shell_call", "image_generation_call", "tool_search_call",
                    }:
                        continue
                    yield f"{path.stem}:{number}", entry.get("timestamp"), p.get("name", p["type"]), p.get("arguments", p.get("input"))
                elif (
                    entry.get("type") == "assistant"
                    or (source == "cursor" and entry.get("role") == "assistant")
                    or (source == "pi" and entry.get("type") == "message")
                ):
                    for index, block in enumerate(entry.get("message", {}).get("content", [])):
                        if isinstance(block, dict) and block.get("type") in {"tool_use", "toolCall"}:
                            yield block.get("id") or f"{path.stem}:{number}:{index}", entry.get("timestamp"), block.get("name"), block.get("input", block.get("arguments"))


def provider_calls(root, provider):
    seen = set()
    paths = root.rglob("*.jsonl")
    for path in sorted(paths):
        if provider == "antigravity" and "transcript_full" not in path.parts:
            continue
        if provider == "gemini" and path.parent.name != "chats":
            continue
        if provider == "antigravity":
            index = path.parts.index("transcript_full")
            conversation = path.parts[index - 4]
        else:
            conversation = path.stem
        with path.open("rb") as lines:
            for number, line in enumerate(lines, 1):
                try:
                    row = json.loads(line)
                except (ValueError, UnicodeError):
                    continue
                if not isinstance(row, dict):
                    continue
                for index, tool in enumerate(row.get("tool_calls" if provider == "antigravity" else "toolCalls") or []):
                    if not isinstance(tool, dict):
                        continue
                    step = row.get("step_index", f"{path.stem}:{number}")
                    ident = tool.get("id") or f"{conversation}:{step}:{index}"
                    if ident in seen:
                        continue
                    seen.add(ident)
                    yield ident, tool.get("timestamp") or row.get("created_at") or row.get("timestamp"), tool.get("name"), tool.get("args")


def opencode_calls(path):
    if not path.is_file():
        return
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        tables = {name for name, in db.execute("select name from sqlite_schema where type='table'")}
        if "part" in tables:
            for ident, timestamp, payload in db.execute(
                "select id,time_created,data from part where json_extract(data,'$.type')='tool'"
            ):
                row = json.loads(payload)
                yield ident, timestamp, row.get("tool"), (row.get("state") or {}).get("input")
        if "session_part" in tables:
            for message, ordinal, timestamp, payload in db.execute(
                "select message_id,ordinal,time_created,data from session_part where type='tool'"
            ):
                row = json.loads(payload)
                yield f"{message}:{ordinal}", timestamp, row.get("name") or row.get("tool"), (row.get("state") or {}).get("input")


def terminalbench_calls(paths):
    import pyarrow.parquet as parquet

    for path in paths:
        batches = parquet.ParquetFile(path).iter_batches(
            columns=["trial_id", "steps"], batch_size=128
        )
        for batch in batches:
            for row in batch.to_pylist():
                for offset, step in enumerate(json.loads(row["steps"] or "[]") or []):
                    for index, tool in enumerate(step.get("tools") or []):
                        name = tool.get("fn") or tool.get("name")
                        yield f"{row['trial_id']}:{offset}:{index}", step.get("timestamp"), name, tool


def t3_calls(name):
    path = HOME / ".t3/userdata" / name
    if not path.is_file():
        return
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as db:
        if name == "state.sqlite":
            rows = db.execute("select activity_id,created_at,payload_json from projection_thread_activities where kind='tool.completed'")
            for ident, timestamp, payload in rows:
                p = json.loads(payload)
                item = (p.get("data") or {}).get("item") or {}
                yield ident, timestamp, item.get("tool") or p.get("itemType"), item.get("command")
        else:
            rows = db.execute("""
                select turn_item_id,updated_at,type,payload_json
                from orchestration_v2_projection_turn_items
                where type in ('command_execution','dynamic_tool','file_change','file_search',
                               'web_search','subagent','todo_list','user_input_request')
            """)
            for ident, timestamp, kind, payload in rows:
                p = json.loads(payload)
                yield ident, timestamp, p.get("toolName") or kind, p.get("input")


def commands(name, args):
    if name == "exec" and isinstance(args, str) and "tools.exec_command" in args:
        for match in JS_COMMAND.finditer(args):
            raw = match[1]
            if raw[0] == "`":
                if "${" not in raw:
                    yield raw[1:-1].replace(r"\`", "`").replace(r"\$", "$")
                continue
            try:
                value = json.loads(raw) if raw[0] == '"' else ast.literal_eval(raw)
            except (ValueError, SyntaxError):
                continue
            if isinstance(value, str):
                yield value
        return
    yield command_text(name, args)


def command_text(name, args):
    if isinstance(args, str) and args.startswith("{"):
        try:
            args = json.loads(args)
        except ValueError:
            pass
    if isinstance(args, dict):
        return args.get("cmd") or args.get("command") or args.get("CommandLine")
    if name in {"command_execution", "Bash", "bash", "shell_command"}:
        return args
    return None


def csv_cell(value):
    value = "" if value is None else str(value)
    return "'" + value if value.lstrip().startswith(("=", "+", "-", "@")) else value


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--terminalbench", nargs="+", type=Path, help="Analyze public Parquet shards instead of local logs")
    opts = parser.parse_args()
    feature_counts = Counter()
    seen = set()
    sources = [
        ("codex", transcript_calls(HOME / ".codex/sessions", "codex")),
        ("codex", transcript_calls(HOME / ".codex/archived_sessions", "codex")),
        ("claude", transcript_calls(HOME / ".claude/projects", "claude")),
        ("t3_legacy", t3_calls("state.sqlite")),
        ("t3", t3_calls("statev2.sqlite")),
        ("opencode", opencode_calls(HOME / ".local/share/opencode/opencode.db")),
        ("opencode_next", opencode_calls(HOME / ".local/share/opencode/opencode-next.db")),
        ("cursor", transcript_calls(HOME / ".cursor/projects", "cursor")),
        ("pi", transcript_calls(HOME / ".pi/agent/sessions", "pi")),
        ("gemini", provider_calls(HOME / ".gemini/tmp", "gemini")),
        ("antigravity_t3", provider_calls(HOME / ".t3/userdata/providers", "antigravity")),
        ("antigravity_cli", provider_calls(HOME / ".gemini/antigravity-cli/brain", "antigravity")),
        ("antigravity_desktop", provider_calls(HOME / ".gemini/antigravity/brain", "antigravity")),
    ]
    prefix = "public-" if opts.terminalbench else ""
    if opts.terminalbench:
        sources = [("terminalbench", terminalbench_calls(opts.terminalbench))]
    with open(f"{prefix}tool-calls.csv", "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle)
        writer.writerow(["source", "record", "timestamp", "tool", "python_invocations",
                         "recoverable_sources", *MODES, "python_features"])
        for source, calls in sources:
            for ident, timestamp, name, args in calls:
                if (source, ident) in seen:
                    continue
                seen.add((source, ident))
                scripts = [script for command in commands(name, args) for script in invocations(command)]
                modes = Counter(mode for mode, _ in scripts)
                extracted = [features(code) for _, code in scripts if code is not None]
                for found in extracted:
                    feature_counts.update((source, feature) for feature in found)
                found = set().union(*extracted)
                values = [source, ident, timestamp, name, len(scripts), len(extracted),
                          *(modes[mode] for mode in MODES), " ".join(sorted(found))]
                writer.writerow(map(csv_cell, values))
    with open(f"{prefix}python-features.csv", "w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle)
        writer.writerow(["source", "feature", "scripts"])
        for (source, feature), count in feature_counts.most_common():
            writer.writerow([source, feature, count])


if __name__ == "__main__":
    main()

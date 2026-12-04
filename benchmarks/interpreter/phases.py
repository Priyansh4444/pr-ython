import ast
import json
import pathlib
import random
import statistics
import tempfile
import time

def main():
    with tempfile.TemporaryDirectory() as directory:
        path = pathlib.Path(directory) / "sample.json"
        path.write_text(json.dumps([{"v": i} for i in range(200)]))
        snippets = {
            "print": "result = 'ok'",
            "path+json": f"from pathlib import Path\nimport json\nresult = sum(r['v'] for r in json.loads(Path({str(path)!r}).read_text()) if r['v'] % 2)",
            "loop_top": """
result = 0
for i in range(100_000):
    result += (i * 7) % 19
""",
            "loop_local": """
def run():
    total = 0
    for i in range(100_000):
        total += (i * 7) % 19
    return total
result = run()
""",
            "loop_global": """
total = 0
def run():
    global total
    for i in range(100_000):
        total += (i * 7) % 19
    return total
result = run()
""",
        }
        rng = random.Random(7102)
        print("snippet,phase,median_us,p95_us")
        for label, snippet in snippets.items():
            tree = ast.parse(snippet)
            code = compile(tree, "<test>", "exec")
            env = {}
            exec(code, env)
            if label.startswith("loop_"):
                assert env["result"] == 899994
            calls = {
                "parse_ast": lambda: ast.parse(snippet),
                "compile": lambda: compile(snippet, "<test>", "exec"),
                "eval_code": lambda: exec(code, {}),
            }
            results = {phase: [] for phase in calls}
            for _ in range(150):
                for phase in rng.sample(list(calls), len(calls)):
                    t0 = time.perf_counter_ns()
                    calls[phase]()
                    results[phase].append((time.perf_counter_ns() - t0) / 1e3)
            for phase, times in results.items():
                print(f"{label},{phase},{statistics.median(times):.3f},{sorted(times)[141]:.3f}", flush=True)
if __name__ == "__main__":
    main()

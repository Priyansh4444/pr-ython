import json
import sys
from collections import Counter, defaultdict

rows = [
    {"id": i, "team": f"team-{i % 7}", "score": (i * 37) % 101 / 2, "tags": ["a", "b", "ünï"][: i % 4], "meta": {"ok": i % 3 == 0, "note": None}}
    for i in range(400)
]
text = json.dumps(rows, indent=2)
data = json.loads(text)
totals = defaultdict(list)
for row in data:
    totals[row["team"]].append(row["score"])
for team, scores in sorted(totals.items(), key=lambda item: -sum(item[1])):
    print(f"{team:<10} n={len(scores):>4} avg={sum(scores) / len(scores):8.2f} max={max(scores)}")
tags = Counter(tag for row in data for tag in row["tags"])
print(tags.most_common(3), len(text), sum(1 for r in data if r["meta"]["ok"]))
print(json.dumps({"args": sys.argv[1:], "keys": sorted(data[0])}, ensure_ascii=False))
for line in text.splitlines()[:40]:
    key, _, value = line.strip().partition(":")
    if value:
        print(key.strip('"'), value.strip(" ,"))

import json
import os
import tempfile

# `for line in open(...)` with `obj = json.loads(line)` reads only the wanted values.
# Every kind of value must decode to what it holds, wherever it sits in the line.
rows = [
    '{"id": 0, "name": "a", "score": 0.5}',
    '{"id": 7, "name": "b", "score": -1.25e3}',
    '{"name": "c", "score": 3, "id": -12}',
    '{"id": 123456789012345678901234567890, "name": "d", "score": 1E-2}',
    '{"id":  42 , "name": "\\u00e9", "score": 0}',
    '{"score": 2.0, "id": 9, "name": "f"}',
]
with tempfile.TemporaryDirectory() as tmp:
    path = os.path.join(tmp, "values.jsonl")
    with open(path, "w", encoding="utf-8") as out:
        out.write("\n".join(rows) + "\n")

    total = 0
    for line in open(path, encoding="utf-8"):
        row = json.loads(line)
        total += row["id"]
    print("sum:", total)

    last = None
    for text in open(path, encoding="utf-8"):
        record = json.loads(text)
        last = record["score"]
    print("last score:", last, type(last).__name__)

    scores = 0.0
    names = ""
    for entry in open(path, encoding="utf-8"):
        item = json.loads(entry)
        scores += item["score"]
        names += item["name"]
    print("scores:", scores, "names:", names)

    big = []
    lines = 0
    for raw in open(path, encoding="utf-8"):
        obj = json.loads(raw)
        lines += 1
        if obj["id"] > 100:
            big.append(obj["id"])
    print("lines:", lines, "big:", big)

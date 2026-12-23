# %% json_load
import json
data = json.load(open("data.json"))
print(len(data["rows"]), sum(row["ms"] for row in data["rows"]))
# %% json_dump
import json
rows = [{"id": i, "name": f"n{i}", "tags": ["a", "b"], "ratio": i / 3, "ok": True, "none": None} for i in range(30_000)]
print(len(json.dumps(rows)), len(json.dumps(rows, indent=2, sort_keys=True)))
# %% json_lines
import json
totals = {}
for line in open("data.jsonl"):
    row = json.loads(line)
    totals[row["kind"]] = totals.get(row["kind"], 0) + row["ms"]
print(totals)
# %% csv_dict_reader
import csv
with open("data.csv", newline="") as file:
    rows = list(csv.DictReader(file))
print(len(rows), sum(float(row["price"]) for row in rows if row["kind"] == "k3"))
# %% csv_write
import csv, io
out = io.StringIO()
writer = csv.writer(out)
for i in range(60_000):
    writer.writerow([i, f"name, {i}", i / 7, None])
print(len(out.getvalue()))
# %% dates
from datetime import datetime, timedelta
start = datetime(2026, 1, 1)
total = 0
for i in range(30_000):
    moment = start + timedelta(minutes=i * 7)
    total += datetime.fromisoformat(moment.isoformat()).day + len(moment.strftime("%Y-%m-%d %H:%M"))
print(total, (datetime.strptime("2026-05-04", "%Y-%m-%d") - start).days)
# %% hashing
import hashlib, zlib, base64
data = open("log.txt", "rb").read()
print(hashlib.sha256(data).hexdigest(), hashlib.md5(data).hexdigest(), zlib.crc32(data), len(base64.b64encode(data)))
# %% compress
import gzip, zlib
data = open("log.txt", "rb").read()[:2_000_000]
print(len(gzip.decompress(gzip.compress(data, 6))), zlib.decompress(zlib.compress(data)) == data)
# %% toml
import tomllib
text = "\n".join(f"[section{i}]\nname = \"n{i}\"\nvalues = [1, 2, 3]\nratio = 1.5\n" for i in range(2_000))
print(len(tomllib.loads(text)))
# %% xml
import xml.etree.ElementTree as ET
text = "<root>" + "".join(f"<item id='{i}'><name>n{i}</name></item>" for i in range(8_000)) + "</root>"
root = ET.fromstring(text)
print(sum(int(item.get("id")) for item in root.iter("item")), len(root.findall("item/name")))
# %% html
from html.parser import HTMLParser
class Links(HTMLParser):
    count = 0
    def handle_starttag(self, tag, attrs):
        self.count += tag == "a" and "href" in dict(attrs)
parser = Links()
parser.feed("<p>text <a href='x'>link</a></p>\n" * 5_000)
print(parser.count)
# %% ast_walk
import ast
source = "def f(a, b=1):\n    return [a + b for x in range(3) if x]\n" * 1_500
print(sum(isinstance(node, ast.Call) for node in ast.walk(ast.parse(source))))
# %% pickle
import pickle
rows = [{"id": i, "name": f"n{i}", "size": i / 3} for i in range(30_000)]
print(pickle.loads(pickle.dumps(rows)) == rows)
# %% unicodedata
import unicodedata
text = "Crème brûlée à la carte " * 3_000
print(len(unicodedata.normalize("NFD", text)), sum(unicodedata.category(c) == "Ll" for c in text))

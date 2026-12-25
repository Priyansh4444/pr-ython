import sys
counts = {}
for w in sys.stdin.read().split(): counts[w.lower().strip(".,")] = counts.get(w.lower().strip(".,"), 0) + 1
for w, n in sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:10]: print(f"{n:4} {w}")

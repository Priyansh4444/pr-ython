words = []
seed = 42
letters = "etaoinshrdlucmfw"
for _ in range(250000):
    seed = (seed * 1103515245 + 12345) % 2147483648
    a = letters[seed % 16]
    b = letters[(seed // 16) % 16]
    c = letters[(seed // 256) % 16]
    words.append(a + b + c if seed % 7 else a + b)
text = " ".join(words)
total = 0
for r in range(4):
    counts = {}
    for w in text.split():
        counts[w] = counts.get(w, 0) + 1
    total += len(counts)
top = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))[:8]
for w, n in top:
    print(f"{w:<5}{n:>6}")
print(total, len(text), text.upper().count("ETA"), text.replace("e", "_").count("_"))

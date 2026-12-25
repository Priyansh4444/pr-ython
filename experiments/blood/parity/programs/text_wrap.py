text = """It was the best of times, it was the worst of times, it was the age of wisdom,
it was the age of foolishness, it was the epoch of belief"""
def wrap(t, w):
    lines, cur = [], ""
    for word in t.split():
        if cur and len(cur) + 1 + len(word) > w: lines.append(cur); cur = word
        else: cur = (cur + " " + word).strip()
    return lines + [cur]
for l in wrap(text, 30): print(f"|{l:<30}|{l.center(32, '.')}")
freq = {}
for ch in text.lower():
    if ch.isalpha(): freq[ch] = freq.get(ch, 0) + 1
print("".join(sorted(freq, key=lambda c: (-freq[c], c))), max(freq.values()))

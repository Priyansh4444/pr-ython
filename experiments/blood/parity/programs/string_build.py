s = ""
for i in range(3000): s += str(i % 10)
print(len(s), s[:20], s[-5:], s.count("9"))
parts = []
for i in range(500): parts.append(chr(97 + i % 26))
w = "".join(parts); t = w; t += "!"; w += "?"
print(w[-3:], t[-3:], len(w), w.find("xyz"), w.rfind("abc"), w[::50])
x = "ab" * 200; y = x + "c"; z = x + "d"; print(y[-2:], z[-2:], x[-2:], len(x), y < z)
print("é" * 3 + "a", len("é" * 300 + "b"), ("é" * 300 + "b")[-2:], ("é" * 300 + "b" + "c")[299:302])

s = "naïve café — 日本 😀"
print(s, len(s), s.upper(), s[3], s[-1], s.split(), s.find("日"), s.encode("utf-8") if False else "")
print("ß".upper() if False else "é".upper(), "É".lower(), "ñ" in "año", sorted("éaz"), "Ω".lower(), "日本".center(6, "*"), f"{'é':>4}|")
print(s.replace("é", "e"), "a\u0301", len("a\u0301"), "x²"[0], [c for c in "aé😀"], "é" < "z", "é" == "e\u0301")

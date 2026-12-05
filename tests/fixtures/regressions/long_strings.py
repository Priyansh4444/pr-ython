# Character indexing, slicing, len() and positional search on long strings, ASCII and not.
# Long non-ASCII strings use a cached position index; every answer must match a plain scan.
texts = [
    "a{b:c} /* é */ 'x' " * 400,
    "plain ascii only " * 300,
    ("日本語テキスト" + "🙂" * 3 + "z") * 90,
    "é" * 1000,
]
for s in texts:
    n = len(s)
    total = 0
    j = 0
    while j < n:
        c = s[j]
        if s[j:j + 2] == "/*":
            total += 1000
        total += ord(c) % 7
        j += 37
    picks = [s[0], s[-1], s[n // 2], s[n // 3:n // 3 + 5], s[-9:], s[100:40], s[5:900:97]]
    hits = [s.find("x", k) for k in (0, 63, 64, 65, n - 3, n + 5)]
    hits += [s.rfind("é"), s.find("🙂", 200), s.index("z") if "z" in s else -1, s.count("é", 10, 500)]
    starts = [s.startswith("/*", k) for k in range(0, 200, 13)]
    print(n, total, picks, hits, sum(starts))
    for bad in (n, -n - 1):
        try:
            s[bad]
        except IndexError as e:
            print("IndexError", e)

"""Searches in bytes with and without a start and an end."""
data = b"abcabc\xff"
bounds = [(), (1,), (3,), (None, 4), (2, 5), (-3,), (-99, -1), (7,), (8,), (5, 2), (True, 2**63 - 1)]
searches = {
    "find": lambda *given: data.find(*given),
    "rfind": lambda *given: data.rfind(*given),
    "index": lambda *given: data.index(*given),
    "rindex": lambda *given: data.rindex(*given),
    "count": lambda *given: data.count(*given),
    "startswith": lambda *given: data.startswith(*given),
    "endswith": lambda *given: data.endswith(*given),
}
for name, search in searches.items():
    for needle in [b"c", b"", b"zz", 255, (b"c", b"b"), "c", None]:
        row = []
        for given in bounds:
            try:
                row.append(search(needle, *given))
            except (TypeError, ValueError) as error:
                row.append(f"{type(error).__name__}: {error}")
        print(name, needle, row)
for bad in [(b"a", "1"), (b"a", 0, 1.5), (256,), (-1, 2)]:
    try:
        print(data.find(*bad))
    except (TypeError, ValueError) as error:
        print(type(error).__name__, error)

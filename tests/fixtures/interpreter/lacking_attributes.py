"""Attributes that values of built-in types lack."""

for v in (1, 1.5, "s", None, [1], (1,), {}, range(3)):
    for f in (0, 1, 2, 3):
        try:
            if f == 0:
                v.count
            elif f == 1:
                v.count += 1
            else:
                v.append += 1
            print("fine")
        except Exception as e:
            print(f, type(e).__name__, e)

values = ["", "  A", "A Ω:foo", "A:ß:bar", "İİ :bar", "\x1cxxx ", "a", "y:b:a"]
for rows in (values, tuple(values)):
    print([s.split(":", 1)[0].lower() for s in rows if ":" in s])
    print([s.rsplit(":", 1)[1].upper() for s in rows if ":" in s])
    print([s.split(" ", 1)[0] for s in rows if "Z" not in s])
    print([s.lstrip().upper() for s in rows if s.endswith(" ")])
    print([s.rstrip() for s in rows if s.startswith("A")])
    print([s.strip().lower() for s in rows])
    print([s for s in rows if "" in s], [s.upper() for s in rows])
    try:
        print([s.split(":", 1)[1].lower() for s in rows])
    except IndexError as e:
        print(str(e))

events = []


class Other:
    def lower(self):
        events.append("called")
        mixed.append("LAST")
        return "custom"


mixed = ["FIRST", Other()]
print([s.lower() for s in mixed], events)
outer = "OUT"
print([outer.lower() for s in values if s.startswith("A")])
print([s.lower() for s in values if "O" in outer])
print([s.split(":", 1)[0].upper() for s in iter(values) if s.endswith("bar")])

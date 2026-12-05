# Random CSV text and rows through csv.reader and csv.writer under random dialects.
# Every row, error message and line count must match CPython's _csv exactly.
import csv
import sys

state = 12345


def rand(n):
    global state
    state = (state * 1103515245 + 12345) % 2147483648
    return (state >> 8) % n


def pick(options):
    return options[rand(len(options))]


ALPHABET = ["a", "b", "c", " ", ",", ";", "\t", "|", '"', "'", "\\", "~", "\n", "\r", "\r\n", "é", "1", "."]


def dialect(writing):
    quoting = pick([0, 1, 2, 3, 4, 5]) if writing else pick([0, 1, 3])
    options = {
        "delimiter": pick([",", ";", "\t", "|", " "]),
        "quotechar": pick(['"', "'", None]) if quoting == 3 else pick(['"', "'"]),
        "escapechar": pick([None, "\\", "~"]),
        "doublequote": pick([True, False]),
        "quoting": quoting,
    }
    if writing:
        options["lineterminator"] = pick(["\r\n", "\n", "!\n"])
    else:
        options["strict"] = pick([True, False])
        used = [options["delimiter"], options["quotechar"], options["escapechar"]]
        options["skipinitialspace"] = " " not in used and pick([True, False])
    used = [options["delimiter"], options["quotechar"], options["escapechar"]]
    if any(c is not None and used.count(c) > 1 for c in used):
        return None
    if writing and any(c is not None and c in options["lineterminator"] for c in used):
        return None
    return options


def text():
    return "".join(pick(ALPHABET) for _ in range(rand(24)))


def field():
    kind = rand(7)
    if kind == 0:
        return None
    if kind == 1:
        return rand(1000) - 500
    if kind == 2:
        return rand(1000) / 8
    if kind == 3:
        return pick([True, False])
    return text()


def read_case(n):
    options = dialect(False)
    if options is None:
        return
    lines = text().splitlines(keepends=True) + [text() for _ in range(rand(3))]
    reader = csv.reader(lines, **options)
    out = []
    try:
        for row in reader:
            out.append(row)
    except csv.Error as e:
        out.append(("Error", str(e)))
    print(n, "read", sorted(options.items(), key=str), repr(lines), out, reader.line_num)


def write_case(n):
    options = dialect(True)
    if options is None:
        return
    rows = [[field() for _ in range(rand(4))] for _ in range(1 + rand(3))]
    sys.stdout.write(f"{n} write {sorted(options.items(), key=str)} {rows!r}\n")
    writer = csv.writer(sys.stdout, **options)
    for row in rows:
        try:
            writer.writerow(row)
        except csv.Error as e:
            print("Error:", e)
    print()


for n in range(3000):
    read_case(n)
    write_case(n)

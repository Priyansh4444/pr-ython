# csv through real files: writer and reader round trips, DictReader and DictWriter, line
# counts, and files opened with newline='' that hold a lone carriage return.
import csv
import sys

rows = [["name", "note", "n"], ["a,b", 'say "hi"', 1], ["multi\nline", "", 2.5], ["", None, True]]
with open("out.csv", "w", newline="") as f:
    w = csv.writer(f)
    print(w.writerow(rows[0]))
    w.writerows(rows[1:])
with open("out.csv", newline="") as f:
    r = csv.reader(f)
    header = next(r)
    print(header, r.line_num)
    for row in r:
        print(row, r.line_num)
with open("out.csv", newline="") as f:
    d = csv.DictReader(f)
    print(d.fieldnames, d.line_num)
    for row in d:
        print(row, d.line_num)
with open("out.csv") as f:
    print(list(csv.reader(f)))

with open("cr.txt", "w", newline="") as f:
    f.write('a,b\rc,"d\re"\r\nf\n')
with open("cr.txt", newline="") as f:
    print(f.readlines())
with open("cr.txt", newline="") as f:
    print([line for line in f])
with open("cr.txt", newline="") as f:
    print(f.readline(), f.readline())
with open("cr.txt", newline="") as f:
    r = csv.reader(f)
    print(list(r), r.line_num)
with open("cr.txt") as f:
    print(list(csv.reader(f)))
with open("cr.txt", newline="\n") as f:
    try:
        print(list(csv.reader(f)))
    except csv.Error as e:
        print("Error:", e)

w = csv.writer(sys.stdout, quoting=csv.QUOTE_ALL, lineterminator="\n")
w.writerow([1, "x", None])
w = csv.writer(sys.stdout, quoting=csv.QUOTE_NONNUMERIC)
w.writerow([1, "x", None, 2.0, False])
w = csv.writer(sys.stdout, delimiter="\t", quoting=csv.QUOTE_NONE, escapechar="\\")
w.writerow(["a\tb", 'q"', "c\\d"])
w.writerow([])
for quoting in range(6):
    try:
        csv.writer(sys.stdout, quoting=quoting, escapechar="\\").writerow([""])
        csv.writer(sys.stdout, quoting=quoting, escapechar="\\").writerow([None])
    except csv.Error as e:
        print(quoting, "Error:", e)
try:
    csv.writer(sys.stdout).writerow(5)
except csv.Error as e:
    print("Error:", e)
csv.writer(sys.stdout, "excel-tab").writerow("abc")
csv.writer(sys.stdout, dialect="unix").writerow(["u", 1])

dw = csv.DictWriter(sys.stdout, fieldnames=["a", "b"], restval="?")
print(dw.writeheader())
dw.writerow({"a": 1})
try:
    dw.writerow({"a": 1, "c": 2})
except ValueError as e:
    print("ValueError:", e)
csv.DictWriter(sys.stdout, ["a"], extrasaction="IGNORE").writerows([{"a": 1, "z": 3}, {}])
try:
    csv.DictWriter(sys.stdout, ["a"], extrasaction="Skip")
except ValueError as e:
    print("ValueError:", e)
print(csv.DictWriter(sys.stdout, ("x", "y")).fieldnames)
row = {"a": 1, "b": 2}
for names in row.keys(), row:
    dw = csv.DictWriter(sys.stdout, names)
    dw.writeheader()
    dw.writerow(row)
    print(dw.fieldnames)
    try:
        dw.writerow({"a": 1, "z": 3})
    except ValueError as e:
        print("ValueError:", e)
    row["c"] = 3
    dw.writeheader()
    dw.writerow({"c": 4})
    del row["c"]

print(list(csv.DictReader(["h1,h2", "1", "1,2,3", "", "4,5"], restkey="extra", restval="R")))
d = csv.DictReader(iter(["", "", "a,a,b", "1,2,3", ""]))
print(d.line_num, d.fieldnames, d.line_num, list(d), d.line_num)
d = csv.DictReader(["1,2", "3"], fieldnames=iter(["p", "q"]))
print(next(d), next(d), d.line_num, d.fieldnames)
print(list(csv.DictReader([])), csv.DictReader([]).fieldnames)
r = csv.reader(["x", "y"])
print(next(r), next(r), next(r, "done"), r.line_num)
for bad in [['"a"b'], ['a,"b']]:
    try:
        print(list(csv.reader(bad, strict=True)))
    except csv.Error as e:
        print("strict:", e)
r = csv.reader(["a\rb", "c"])
try:
    next(r)
except csv.Error as e:
    print("Error:", e, r.line_num)
print(next(r), r.line_num)
print(list(csv.reader(["x" * 131072])) == [["x" * 131072]])
try:
    list(csv.reader(["x" * 131073]))
except csv.Error as e:
    print("Error:", e)
print(csv.QUOTE_MINIMAL, csv.QUOTE_ALL, csv.QUOTE_NONNUMERIC, csv.QUOTE_NONE, csv.QUOTE_STRINGS, csv.QUOTE_NOTNULL)
print(issubclass(csv.Error, Exception))

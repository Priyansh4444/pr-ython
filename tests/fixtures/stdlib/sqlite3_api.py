# sqlite3: queries, parameters, transactions, rows and every error message, in memory and in files.
import os
import sqlite3
import tempfile
from contextlib import closing
from pathlib import Path


def attempt(label, action):
    try:
        print(label, "->", action())
    except Exception as error:
        code = getattr(error, "sqlite_errorcode", None)
        name = getattr(error, "sqlite_errorname", None)
        print(label, "!!", type(error).__name__, error, code, name)


con = sqlite3.connect(":memory:")
cur = con.cursor()
print(cur.description, cur.rowcount, cur.lastrowid, cur.arraysize, con.isolation_level == "")
made = cur.execute("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT NOT NULL, size REAL, data BLOB, UNIQUE(name))")
print(made is cur, cur.description, cur.rowcount, cur.lastrowid, con.in_transaction)
cur.execute("INSERT INTO t (name, size, data) VALUES (?, ?, ?)", ("a", 1.5, b"\x00\xff"))
print(cur.rowcount, cur.lastrowid, con.in_transaction, con.total_changes)
cur.execute("INSERT INTO t (name, size) VALUES (:name, :size)", {"name": "ü€😀", "size": 2, "more": 1})
cur.executemany("INSERT INTO t (name, size) VALUES (?, ?)", [("c", True), ["d", None], ("e", -(2**63))])
print(cur.rowcount, cur.lastrowid)
cur.executemany("INSERT INTO t (name) VALUES (?)", ((f"g{i}",) for i in range(3)))
print(cur.rowcount, cur.lastrowid, con.total_changes)
con.commit()
print(con.in_transaction)

print(cur.execute("SELECT * FROM t ORDER BY id").fetchall())
print(cur.description)
print(cur.rowcount, cur.fetchone(), cur.fetchall(), cur.fetchmany(3))
cur.execute("SELECT id, name AS n FROM t ORDER BY id")
print(cur.fetchone(), cur.fetchmany(), cur.fetchmany(2), cur.fetchmany(size=2), list(cur), next(cur, "done"))
for number, (name,) in enumerate(con.execute("SELECT name FROM t WHERE size IS NULL")):
    print(number, name)
print([row for row in con.execute("SELECT count(*), max(size), typeof(data) FROM t")])
print(dict(con.execute("SELECT id, name FROM t WHERE id < 3")))
print(con.execute("SELECT ?, ?, ?", "xyz").fetchone())
print(con.execute("SELECT ?1 + ?1", (4,)).fetchone(), con.execute("SELECT :a || @b || $c", dict(a=1, b=2, c=3)).fetchone())
print(con.execute("SELECT ?, ?", (float("nan"), float("inf"))).fetchone())
print(con.execute("SELECT x'', '', zeroblob(2), ?, ?", (b"", bytearray(b"ab"))).fetchone())
print(con.execute("SELECT 9223372036854775807, 1e300, 0.1 + 0.2, 3 / 2, 3 / 2.0").fetchone())
print(con.execute("SELECT sqrt(16), power(2, 10), upper('a'), json_extract('{\"a\": [1, 2]}', '$.a[1]')").fetchone())
print(con.execute("").fetchall(), con.execute("-- nothing\n /* at all */ ").fetchone())
print(con.execute("-- first\n/* then */ SELECT 1 -- last\n ;  -- more").fetchone())
print(con.execute("PRAGMA foreign_keys").fetchone(), con.execute("PRAGMA table_info(t)").fetchall())

# Changing rows.
cur.execute("UPDATE t SET size = 0 WHERE id > 2")
print(cur.rowcount, con.in_transaction)
con.rollback()
print(con.in_transaction, con.execute("SELECT count(*) FROM t WHERE size = 0").fetchone())
cur.execute("  /* note */ delete FROM t WHERE name LIKE 'g%'")
print(cur.rowcount)
cur.execute("REPLACE INTO t (id, name) VALUES (1, 'A')")
print(cur.rowcount, cur.lastrowid)
cur.execute("INSERT INTO t (name) VALUES ('r1'), ('r2') RETURNING id, name")
print(cur.rowcount, cur.fetchall(), cur.rowcount, cur.description[0][0])
con.commit()
cur.executescript("""
    CREATE TABLE u (k, v);
    INSERT INTO u VALUES (1, 'one');  -- ends with a comment
    INSERT INTO u VALUES (2, 'two; three');
""")
print(con.in_transaction, con.execute("SELECT * FROM u").fetchall())
print(con.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 5) SELECT sum(i) FROM n").fetchone())

# Two cursors on one text, and a cursor used again before its rows are read.
one, two = con.execute("SELECT id FROM t ORDER BY id"), con.execute("SELECT id FROM t ORDER BY id")
print(one.fetchone(), two.fetchone(), one.fetchone(), two.fetchone())
one.execute("SELECT 'again'")
print(one.fetchall(), len(two.fetchall()))
for (identity,) in con.execute("SELECT id FROM t ORDER BY id"):
    con.execute("UPDATE t SET size = ? WHERE id = ?", (identity * 10, identity))
print(con.execute("SELECT id, size FROM t ORDER BY id").fetchall())
con.commit()

# Errors.
attempt("syntax", lambda: con.execute("SELEC 1"))
attempt("table", lambda: con.execute("SELECT * FROM missing"))
attempt("column", lambda: con.execute("SELECT nope FROM t"))
attempt("unique", lambda: con.execute("INSERT INTO t (name) VALUES ('A')"))
attempt("not null", lambda: con.execute("INSERT INTO t (name) VALUES (NULL)"))
attempt("primary", lambda: con.execute("INSERT INTO t (id, name) VALUES (1, 'z')"))
attempt("type", lambda: con.execute("INSERT INTO t (id, name) VALUES ('x', 'z')"))
con.rollback()
attempt("few", lambda: con.execute("SELECT ?, ?", (1,)))
attempt("many", lambda: con.execute("SELECT 1", [1, 2]))
attempt("string", lambda: con.execute("SELECT ?", "long"))
attempt("named", lambda: con.execute("SELECT :a", (1,)))
attempt("nameless", lambda: con.execute("SELECT ?", {"a": 1}))
attempt("missing", lambda: con.execute("SELECT :a, :b", {"a": 1}))
attempt("list", lambda: con.execute("SELECT ?", ([1],)))
attempt("dict", lambda: con.execute("SELECT ?, ?", (1, {})))
attempt("parameters", lambda: con.execute("SELECT ?", 5))
attempt("overflow", lambda: con.execute("SELECT ?", (2**63,)))
attempt("two", lambda: con.execute("SELECT 1; SELECT 2"))
attempt("null", lambda: con.execute("SELECT 1\0"))
attempt("executemany", lambda: con.executemany("SELECT ?", [(1,)]))
attempt("script", lambda: con.executescript("CREATE TABLE v (a); INSERT INTO nope VALUES (1); CREATE TABLE w (a)"))
print([name for (name,) in con.execute("SELECT name FROM sqlite_schema WHERE type = 'table'")])
attempt("text", lambda: con.execute("SELECT cast(x'41ff42' AS TEXT) AS bad").fetchone())
attempt("isolation", lambda: setattr(con, "isolation_level", "SOON"))
attempt("later rows", lambda: con.execute("SELECT abs(CASE i WHEN 3 THEN -9223372036854775808 ELSE i END) FROM (SELECT 1 i UNION ALL SELECT 2 UNION ALL SELECT 3)").fetchall())
attempt("part", lambda: con.executemany("INSERT INTO t (name) VALUES (?)", [("p1",), ("p2",), ("p1",)]))
print(con.in_transaction, con.execute("SELECT count(*) FROM t WHERE name LIKE 'p%'").fetchone())
con.rollback()
for kind in (sqlite3.Error, sqlite3.DatabaseError, sqlite3.OperationalError, Exception):
    try:
        con.execute("SELECT * FROM missing")
    except kind as error:
        print(kind.__name__, repr(error), error.args)

# Rows.
con.row_factory = sqlite3.Row
row = con.execute("SELECT id, name AS Name, size FROM t").fetchone()
print(row["id"], row["NAME"], row[2], row[-1], row[0:2], len(row), row.keys(), tuple(row), dict(row), list(row))
first, *others = row
print(first, others, [type(value).__name__ for value in row], "A" in tuple(row), {**row})
attempt("no key", lambda: row["other"])
attempt("no index", lambda: row[3])
con.row_factory = lambda cursor, row: {column[0]: value for column, value in zip(cursor.description, row)}
print(con.execute("SELECT id, name FROM t LIMIT 2").fetchall())
con.row_factory = None
con.text_factory = bytes
print(con.execute("SELECT name FROM t WHERE id = 2").fetchone())
con.text_factory = lambda text: text.decode(errors="replace")
print(con.execute("SELECT cast(x'41ff42' AS TEXT), 5, 'x'").fetchone())
con.text_factory = str

# Transactions by hand, and with blocks.
con.isolation_level = None
print(con.isolation_level)
con.execute("INSERT INTO u VALUES (3, 'three')")
print(con.in_transaction)
con.execute("BEGIN")
con.execute("DELETE FROM u")
con.execute("ROLLBACK")
print(con.execute("SELECT count(*) FROM u").fetchone())
con.isolation_level = "IMMEDIATE"
print(con.isolation_level)
with con:
    con.execute("INSERT INTO u VALUES (4, 'four')")
print(con.in_transaction)
try:
    with con:
        con.execute("DELETE FROM u")
        raise KeyError("stop")
except KeyError as error:
    print("rolled back", error, con.execute("SELECT count(*) FROM u").fetchone())

cur = con.execute("SELECT * FROM u")
cur.close()
attempt("closed cursor", cur.fetchone)
attempt("closed cursor", lambda: cur.execute("SELECT 1"))
cur = con.execute("SELECT * FROM u")
con.close()
con.close()
attempt("closed", lambda: con.execute("SELECT 1"))
attempt("closed", cur.fetchall)
attempt("closed", con.commit)
attempt("closed", lambda: con.in_transaction)

# Files.
with tempfile.TemporaryDirectory() as folder:
    os.chdir(folder)
    path = Path(folder) / "data base.db"
    attempt("absent", lambda: sqlite3.connect(path.as_uri() + "?mode=ro", uri=True))
    attempt("folder", lambda: sqlite3.connect(folder))
    attempt("no folder", lambda: sqlite3.connect(Path(folder) / "none" / "x.db"))
    print(path.exists())
    with closing(sqlite3.connect(path, timeout=1)) as con:
        print(path.exists(), path.stat().st_size)
        with con:
            con.execute("CREATE TABLE log (at INTEGER, what TEXT)")
            con.executemany("INSERT INTO log VALUES (?, ?)", [(i, f"event {i}") for i in range(500)])
        other = sqlite3.connect("data base.db", timeout=0)
        con.execute("INSERT INTO log VALUES (1000, 'pending')")
        print(other.execute("SELECT count(*) FROM log").fetchone())
        attempt("locked", lambda: other.execute("DELETE FROM log"))
        other.close()
        con.commit()
    con = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    print(con.execute("SELECT count(*), max(at) FROM log").fetchone())
    attempt("read only", lambda: con.execute("DELETE FROM log"))
    con.close()
    Path("broken.db").write_text("this is no database, but it is long enough to look like one" * 20)
    attempt("broken", lambda: sqlite3.connect("broken.db").execute("SELECT * FROM t"))
    con = sqlite3.connect("wal.db")
    print(con.execute("PRAGMA journal_mode=WAL").fetchone())
    con.execute("CREATE TABLE a (b)")
    con.execute("INSERT INTO a VALUES (1)")
    con.commit()
    print(sorted(os.listdir(".")))
    con.execute("ATTACH DATABASE 'data base.db' AS d")
    print(con.execute("SELECT count(*) FROM d.log, a").fetchone())
    con.close()
    print(sorted(os.listdir(".")))
    os.chdir("/")
print(sqlite3.apilevel, sqlite3.paramstyle, issubclass(sqlite3.IntegrityError, sqlite3.DatabaseError))
attempt("absent", lambda: sqlite3.connect(":memory:").execute("SELECT * FROM absent"))

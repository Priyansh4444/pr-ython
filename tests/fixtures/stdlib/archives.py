"""Reading zip and gzip data, and files in memory."""
import base64
import csv
import gzip
import io
import json
import zipfile
import zlib
from pathlib import Path

ARCHIVE = base64.b64decode(
    "UEsDBBQAAAAAAL1oXVgAAAAAAAAAAAAAAAAGAAAAbm90ZXMvUEsDBBQAAAAIAL1oXViKnvACHAAAAMYAAAALAAAAbm90ZXMvYS50eHRLyywqLu"
    "EqTk3Oz0tROLySl6skI7MoJW2IiQIAUEsDBBQAAAAAAL1oXVjnfwNNFAAAABQAAAAIAAAAZGF0YS5jc3ZuYW1lLG4KeCwxCiJ5LCB6IiwyClBL"
    "AwQUAAAICAC9aF1YUTHOkA8AAAANAAAACwAAAOaXpeacrC5qc29uq1bKVrJSiDbUUTCKrQUAUEsDBBQAAAAIAL1oXVgAAAAAAgAAAAAAAAAFAA"
    "AAZW1wdHkDAFBLAwQUAAAAAAC9aF1Y/xlPhgYAAAAGAAAACAAAAGRhdGEuY3N2YWdhaW4KUEsBAhQDFAAAAAAAvWhdWAAAAAAAAAAAAAAAAAYA"
    "AAAAAAAAAAAQAO1BAAAAAG5vdGVzL1BLAQIUAxQAAAAIAL1oXViKnvACHAAAAMYAAAALAAAAAAAAAAAAAACkgSQAAABub3Rlcy9hLnR4dFBLAQ"
    "IUAxQAAAAAAL1oXVjnfwNNFAAAABQAAAAIAAAAAQAAAAAAAACkgWkAAABkYXRhLmNzdmNQSwECFAMUAAAICAC9aF1YUTHOkA8AAAANAAAACwAA"
    "AAAAAAAAAAAApIGjAAAA5pel5pysLmpzb25QSwECFAMUAAAACAC9aF1YAAAAAAIAAAAAAAAABQAAAAAAAAAAAAAAgAHbAAAAZW1wdHlQSwECFA"
    "MUAAAAAAC9aF1Y/xlPhgYAAAAGAAAACAAAAAAAAAAAAAAApIEAAQAAZGF0YS5jc3ZQSwUGAAAAAAYABgBGAQAALAEAAAkAYWxsIG9mIGl0"
)
MEMBERS = base64.b64decode(
    "H4sIAAAAAAAA/8vPS+UqKc/nAgDmC7oSCAAAAB+LCAAFAAAAAP8rKcrPLFY4vJILAIKBj+UJAAAAAAA="
)


def show(*calls):
    for call in calls:
        try:
            print(repr(call()))
        except (ValueError, KeyError, TypeError, OSError, zipfile.BadZipFile) as error:
            print(type(error).__name__, error)


Path("a.zip").write_bytes(ARCHIVE)
Path("damaged.zip").write_bytes(ARCHIVE.replace(b"again", b"AGAIN"))
Path("prefixed.zip").write_bytes(b"#!/bin/sh\n" + ARCHIVE)
Path("text.zip").write_text("text")
Path("a.gz").write_bytes(MEMBERS)
with zipfile.ZipFile("a.zip") as archive:
    print(archive.namelist(), archive.filename, archive.mode, archive.comment, archive.testzip())
    for info in archive.infolist():
        print(info, info.is_dir(), info.date_time, info.CRC, info.file_size, info.compress_size, info.compress_type)
        print(info.header_offset, info.flag_bits, oct(info.external_attr), info.comment, info.extra)
    print(archive.read("notes/a.txt"), archive.read(archive.infolist()[2]), archive.read("data.csv"))
    print(json.loads(archive.read("日本.json")), json.load(archive.open("日本.json")))
    with archive.open("notes/a.txt") as member:
        print(member.name, member.mode, member.readline(), member.read(4), member.tell(), len(member.readlines()))
    with archive.open(archive.infolist()[2]) as member:
        print(list(csv.DictReader(io.TextIOWrapper(member, encoding="utf-8", newline=""))))
    print(list(io.TextIOWrapper(archive.open("notes/a.txt"), "utf-8"))[:3])
    show(lambda: archive.read("missing"), lambda: archive.getinfo("it's"))
    print(archive.getinfo("data.csv") is archive.infolist()[-1])
print(zipfile.ZipFile(Path("prefixed.zip")).infolist()[1].header_offset)
print(len(zipfile.ZipFile(io.BytesIO(ARCHIVE)).namelist()), len(zipfile.ZipFile(open("a.zip", "rb")).namelist()))
damaged = zipfile.ZipFile("damaged.zip", "r")
show(damaged.testzip, lambda: damaged.read("data.csv"))
show(lambda: zipfile.ZipFile("text.zip"), lambda: zipfile.ZipFile("missing.zip"))
print(zipfile.is_zipfile("a.zip"), zipfile.is_zipfile("text.zip"), zipfile.is_zipfile("missing.zip"))

print(gzip.decompress(MEMBERS), gzip.decompress(b""))
with gzip.open("a.gz") as file:
    print(file.name, file.mode, file.readline(), file.tell(), file.seek(1), file.read(), file.read())
with gzip.open("a.gz", "rt", encoding="utf-8") as file:
    print([line.rstrip() for line in file])
print(gzip.GzipFile(fileobj=open("a.gz", "rb")).read(3), gzip.open(io.BytesIO(MEMBERS), "rt").read())
show(lambda: gzip.decompress(b"plain"), lambda: gzip.open("text.zip").read(), lambda: gzip.open("missing.gz"))
print(zlib.decompress(base64.b64decode("eJxLTEqkKgQA0nQeeQ==")), zlib.crc32(b"abc"), zlib.crc32(b"c", zlib.crc32(b"ab")))

text = io.StringIO("one\ntwo é\nthree")
print(text.readline(), text.tell(), text.write("日本"), text.getvalue(), text.read(1), text.seek(0), list(text))
print(text.seek(0, io.SEEK_END), text.write("!"), text.getvalue(), text.read(), text.readable(), text.writable())
data = io.BytesIO(b"abcdef")
print(data.read(2), data.write(b"XY"), data.getvalue(), data.tell(), data.seek(-1, 2), data.write(b"123"), data.getvalue())
with io.StringIO() as out:
    print("a", 1, file=out)
    csv.writer(out).writerow(["b", 'c"d'])
    json.dump({"k": None}, out)
    print(repr(out.getvalue()))
show(out.getvalue, lambda: next(out), lambda: out.write("x"), out.readlines, lambda: list(out))
show(lambda: io.StringIO().write(5), lambda: io.BytesIO().write("x"))

with open("plain", "wb") as file:
    print(file.write(b"0123456789"), file.seek(2), file.write(b"ab"), file.tell(), file.seek(0, 2))
with open("plain", "a") as file:
    print(file.tell(), file.write("end"), file.tell())
with open("plain", "rb") as file:
    print(file.read(3), file.tell(), file.seek(-2, 2), file.read(), file.seek(1), file.read(2), file.seek(1, 1), file.read(1))
with open("plain") as file:
    print(file.read(4), file.seek(0), file.read())
show(lambda: file.read(), lambda: list(file), lambda: open("plain", "rb").seek(0))
print(repr("\u0378\u07fc\u0590\ue000\U0001f600\u200b\ua0f0 日本 é"))

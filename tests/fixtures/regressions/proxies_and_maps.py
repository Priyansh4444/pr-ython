import mmap
import os
import re
import resource
import tempfile
from types import MappingProxyType


def attempt(work):
    try:
        print(repr(work()))
    except Exception as error:
        print(type(error).__name__, error)


settings = {"depth": 3, "name": "tree"}
view = MappingProxyType(settings)
print(view["depth"], len(view), list(view), "name" in view, "size" in view, bool(view))
print(view.get("size"), view.get("size", 7), dict(view), sorted(view.items()), list(view.values()))
settings["size"] = 9
print(view["size"], {**view}, view == settings, view == MappingProxyType(dict(settings)), view.copy())
print([key for key in view], [f"{k}={v}" for k, v in view.items()])
attempt(lambda: view["missing"])
attempt(lambda: MappingProxyType({})["x"])


def assign():
    view["depth"] = 4


attempt(assign)
print(settings["depth"], bool(MappingProxyType({})))

used = resource.getrusage(resource.RUSAGE_SELF)
children = resource.getrusage(resource.RUSAGE_CHILDREN)
print(used.ru_maxrss > 0, used.ru_utime >= 0.0, type(used.ru_stime), len(used), used[2] == used.ru_maxrss)
print(children.ru_nswap, type(children.ru_nvcsw), resource.getpagesize() % 4096)

with tempfile.TemporaryDirectory() as folder:
    path = os.path.join(folder, "data.bin")
    with open(path, "wb") as file:
        file.write(b"first line\nsecond key=12 line\n\x00\x01\xff tail key=345")
    with open(path, "rb") as file:
        with mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ) as data:
            print(len(data), data.size(), data[0], data[-1], data[:5], data[-4:], data[::9], data[5:2])
            print(data.find(b"key"), data.find(b"key", 20), data.rfind(b"key"), data.find(b"none"), data.find(b"first", 1, 8))
            print(data.readline(), data.tell(), data.read(6), data.tell(), data.find(b"first"), data.read(3))
            data.seek(0)
            print(data.read(), data.read(), data.readline())
            print([match.group(1) for match in re.finditer(rb"key=(\d+)", data)], re.search(rb"\x00(.)", data).span())
            attempt(lambda: data[1000])
            attempt(lambda: data.seek(1000))
        attempt(lambda: data[0])
        attempt(lambda: len(data))
        part = mmap.mmap(file.fileno(), 10, prot=mmap.PROT_READ)
        print(part[:], len(part))
        part.close()
        attempt(lambda: mmap.mmap(file.fileno(), 10_000, access=mmap.ACCESS_READ))
    open(path, "wb").close()
    with open(path, "rb") as file:
        attempt(lambda: mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ))

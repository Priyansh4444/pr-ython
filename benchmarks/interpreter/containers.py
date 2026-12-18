"""Time one operation on every entry of a dict or set of 60,000, in milliseconds.

    python3 benchmarks/interpreter/containers.py

Run it with each interpreter to compare. Every figure is the best of five calls, and leaves
out filling the container unless that is what it is about.
"""
import time

N = 60_000


def pop_keys():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    for k in list(d):
        d.pop(k)
    return time.perf_counter() - start


def pop_strings():
    d = {f"key{i}": i for i in range(N)}
    keys = list(d)
    start = time.perf_counter()
    for k in keys:
        d.pop(k)
    return time.perf_counter() - start


def pop_default():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    for k in range(N):
        d.pop(k, None)
    return time.perf_counter() - start


def delete():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    for k in list(d):
        del d[k]
    return time.perf_counter() - start


def delete_newest():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    for k in reversed(list(d)):
        del d[k]
    return time.perf_counter() - start


def popitem():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    while d:
        d.popitem()
    return time.perf_counter() - start


def delete_oldest():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    while d:
        del d[next(iter(d))]
    return time.perf_counter() - start


def keep_newest():
    d = {}
    start = time.perf_counter()
    for i in range(N):
        d[i] = i
        if len(d) > 1000:
            d.pop(next(iter(d)))
    return time.perf_counter() - start


def set_discard():
    s = set(range(N))
    start = time.perf_counter()
    for k in range(N):
        s.discard(k)
    return time.perf_counter() - start


def set_remove():
    s = set(range(N))
    start = time.perf_counter()
    for k in range(N):
        s.remove(k)
    return time.perf_counter() - start


def set_pop():
    s = set(range(N))
    start = time.perf_counter()
    while s:
        s.pop()
    return time.perf_counter() - start


def fill_dict():
    start = time.perf_counter()
    d = {}
    for i in range(N):
        d[i] = i
    return time.perf_counter() - start


def fill_set():
    start = time.perf_counter()
    s = set()
    for i in range(N):
        s.add(i)
    return time.perf_counter() - start


def look_up():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    total = 0
    for i in range(N):
        total += d[i]
    return time.perf_counter() - start


def get():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    total = 0
    for i in range(N):
        total += d.get(i, 0)
    return time.perf_counter() - start


def items():
    d = {i: i for i in range(N)}
    start = time.perf_counter()
    total = 0
    for _, v in d.items():
        total += v
    return time.perf_counter() - start


def set_contains():
    s = set(range(N))
    start = time.perf_counter()
    found = 0
    for i in range(N):
        if i in s:
            found += 1
    return time.perf_counter() - start


def group():
    start = time.perf_counter()
    d = {}
    for i in range(N):
        d.setdefault(i % 1000, []).append(i)
    return time.perf_counter() - start


for work in (
    pop_keys, pop_strings, pop_default, delete, delete_newest, popitem, delete_oldest, keep_newest,
    set_discard, set_remove, set_pop, fill_dict, fill_set, look_up, get, items, set_contains, group,
):
    print(f"{work.__name__:14}{min(work() for _ in range(5)) * 1000:9.2f}")

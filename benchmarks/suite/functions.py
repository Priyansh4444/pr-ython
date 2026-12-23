# %% recursion
def fib(n):
    return n if n < 2 else fib(n - 1) + fib(n - 2)
print(fib(25))
# %% keyword_calls
def area(width, height=2, *, scale=1):
    return width * height * scale
print(sum(area(i, height=3, scale=2) for i in range(150_000)))
# %% star_calls
def log(*args, **kwargs):
    return len(args) + len(kwargs)
total = 0
for i in range(150_000):
    total += log(i, i, key=i, other=i)
print(total)
# %% closures
def adder(step):
    def add(value):
        return value + step
    return add
adders = [adder(i) for i in range(10)]
total = 0
for i in range(20_000):
    for add in adders:
        total = add(total) % 1000
print(total)
# %% lru_cache
import functools
@functools.lru_cache(maxsize=None)
def paths(x, y):
    return 1 if x == 0 or y == 0 else paths(x - 1, y) + paths(x, y - 1)
print(paths(150, 150) % 10 ** 9)
# %% decorator
import functools
def counted(function):
    @functools.wraps(function)
    def wrapper(*args, **kwargs):
        wrapper.calls += 1
        return function(*args, **kwargs)
    wrapper.calls = 0
    return wrapper
@counted
def double(x):
    return x * 2
print(sum(double(i) for i in range(100_000)), double.calls)
# %% generator_pipeline
def numbers(n):
    for i in range(n):
        yield i
def evens(source):
    for value in source:
        if value % 2 == 0:
            yield value
print(sum(value * 3 for value in evens(numbers(300_000))))
# %% yield_from
def walk(tree):
    if isinstance(tree, list):
        for branch in tree:
            yield from walk(branch)
    else:
        yield tree
tree = [[[i, i + 1], [i + 2]] for i in range(20_000)]
print(sum(walk(tree)))
# %% exceptions
def parse(text):
    try:
        return int(text)
    except ValueError:
        return None
    finally:
        pass
print(sum(parse(t) or 0 for t in ["12", "x", "7", "", "3.5"] * 20_000))
# %% with_blocks
import contextlib
@contextlib.contextmanager
def tag(out, name):
    out.append(name)
    yield out
    out.append("/" + name)
out = []
for i in range(30_000):
    with tag(out, "a") as inner:
        inner.append(i)
print(len(out))
# %% match_statement
def act(command):
    match command:
        case ["go", str(direction)]:
            return len(direction)
        case {"kind": "add", "value": int(value)}:
            return value
        case (x, y) if x == y:
            return x
        case _:
            return 0
commands = [["go", "north"], {"kind": "add", "value": 3}, (4, 4), "other"]
print(sum(act(command) for _ in range(40_000) for command in commands))
# %% async_tasks
import asyncio
async def work(i):
    await asyncio.sleep(0)
    return i
async def main():
    return sum(await asyncio.gather(*(work(i) for i in range(3_000))))
print(asyncio.run(main()))
# %% threads
from concurrent.futures import ThreadPoolExecutor
def work(i):
    return sum(range(i))
with ThreadPoolExecutor(4) as pool:
    print(sum(pool.map(work, range(1_000))))

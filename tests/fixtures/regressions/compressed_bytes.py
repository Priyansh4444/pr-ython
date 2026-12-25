"""Compressed data has the bytes that zlib makes of it."""
import gzip, hashlib, random, zlib
rnd = random.Random(77)
def h(b): return len(b), hashlib.md5(b).hexdigest()
datas = [b"", b"a", b"ab", b"abc", b"a" * 1000, bytes(range(256)) * 5, b"hello hello hello hello", b"\0" * 100000]
for i in range(12):
    n = rnd.choice([10, 100, 5000, 70000, 200000])
    k = rnd.choice([2, 4, 20, 256])
    datas.append(bytes(rnd.randrange(k) for _ in range(n)))
    words = [bytes(rnd.randrange(97, 123) for _ in range(rnd.randrange(2, 9))) for _ in range(rnd.choice([10, 1000]))]
    datas.append(b" ".join(rnd.choice(words) for _ in range(n // 6)))
for d in datas:
    print(len(d), zlib.adler32(d), *[h(zlib.compress(d, l)) for l in range(1, 10)], h(zlib.compress(d)), h(gzip.compress(d)), h(gzip.compress(d, compresslevel=9, mtime=5)), h(gzip.compress(d, 1)))
    assert zlib.decompress(zlib.compress(d)) == d

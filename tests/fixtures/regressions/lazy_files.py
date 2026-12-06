# Large files are read as far as the program asks. Line breaks and characters that straddle the
# first chunk, decoding errors far into the file, and side effects that force the rest to be
# read must all give CPython's results. The files live in a fresh directory under /tmp.
import os, sys

root = "/tmp/pr-ython-lazy-%d" % os.getpid()
os.makedirs(root)
peek = 64 * 1024


def make(name, data):
    path = os.path.join(root, name)
    with open(path, "wb") as f:
        f.write(data)
    return path


line = "héllo, wörld — line\n".encode()
plain = make("plain.txt", line * 20000)
crlf = make("crlf.txt", b"a" * (peek - 1) + b"\r\nnext\r\n" + b"x\r\n" * 70000)
cut = make("cut.txt", b"b" * (peek - 1) + "é∑€".encode() * 30000)
bad = make("bad.txt", b"ok\n" * 50000 + b"\xff\xfe broken \xc3\n" + b"tail\n" * 10)
blob = make("blob.bin", bytes(range(256)) * 1000)

with open(plain) as f:
    print(repr(f.read(30)), repr(f.readline()), repr(f.read(5)))
    print(len(f.read()), repr(f.read(3)))
with open(plain, encoding="utf-8") as f:
    head = [next(f) for _ in range(3)]
    print(head, sum(1 for _ in f))
with open(crlf) as f:
    first = f.readline()
    print(len(first), repr(first[-3:]), repr(f.readline()), repr(f.read(4)))
with open(crlf, newline="") as f:
    first = f.readline()
    print(len(first), repr(first[-3:]), repr(f.readline()))
with open(crlf, "rb") as f:
    print(f.read(peek + 1)[-3:], len(f.read()))
with open(cut) as f:
    print(repr(f.read(peek + 2)[-4:]), len(f.read()))
with open(bad, errors="replace") as f:
    print(repr(f.read(6)), f.read().count("�"))
with open(bad, errors="ignore") as f:
    print(len(f.readlines()))
with open(blob, "rb") as f:
    print(f.read(3), len(f.read(70000)), f.read(2), len(f.read()))
f = open(plain)
print(repr(f.read(12)))
sys.stdout.flush()
make("effect.txt", b"written after a partial read\n")
print(repr(f.readline()), len(f.read()))
f.close()
for name in sorted(os.listdir(root)):
    os.remove(os.path.join(root, name))
os.rmdir(root)

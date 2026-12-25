import tempfile, os, math
with tempfile.NamedTemporaryFile("w", suffix=".py") as f:
    f.write("x = 1\n"); f.flush()
    print(open(f.name).read(), f.name.endswith(".py"), os.path.dirname(f.name) == tempfile.gettempdir(), oct(os.stat(f.name).st_mode))
    n = f.name
print(os.path.exists(n), f.closed)
f = tempfile.NamedTemporaryFile(mode='w', delete=False, dir='.', prefix='zz')
f.write("hello"); f.close()
print(os.path.isabs(f.name), open(f.name).read()); os.unlink(f.name)
f = tempfile.NamedTemporaryFile('wb'); n = f.name; f.write(b'abc'); del f
print(os.path.exists(n))
fd, p = tempfile.mkstemp(prefix=".s.", suffix=".t", dir=".")
with os.fdopen(fd, "w", encoding="utf-8") as h:
    print(h.name == fd, h.mode); h.write("é\n")
print(open(p).read(), oct(os.stat(p).st_mode)); os.remove(p)
fd, p = tempfile.mkstemp(); os.close(fd); print(os.path.getsize(p)); os.remove(p)
t = tempfile.mktemp(suffix='.db'); print(os.path.exists(t), t.endswith('.db'), os.path.basename(t).startswith('tmp'))
print(math.nextafter(1, 2), math.nextafter(0.0, -1), math.nextafter(1.0, float('inf')), math.nextafter(3, 3), math.nextafter(float('nan'), 1))

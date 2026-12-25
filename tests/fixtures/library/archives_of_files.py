import tarfile, io, os, shutil, subprocess, tempfile, pathlib, stat
# Only GNU's writes all these formats.
TAR = shutil.which('gtar') or 'tar'
if 'GNU' not in subprocess.run([TAR, '--version'], capture_output=True, text=True).stdout:
    print('no GNU tar'); raise SystemExit
d = pathlib.Path(tempfile.mkdtemp())
src = d/'src'; (src/'sub'/('long'*30)).mkdir(parents=True)
(src/'a.txt').write_text('alpha\nbeta\n'); (src/'run.sh').write_text('#!/bin/sh\n'); os.chmod(src/'run.sh',0o755)
(src/'sub'/('long'*30)/('name'*30+'.txt')).write_text('deep é')
(src/'sub'/'é.txt').write_text('x'*2000)
(src/'link').symlink_to('a.txt'); (src/'sub'/'up').symlink_to('../a.txt')
os.chmod(src/'a.txt',0o666); os.chmod(src/'sub'/'é.txt',0o400)
os.utime(src/'a.txt',(1700000000.25,1700000000.25)); os.utime(src/'sub',(1600000000,1600000000))
def show(t):
    for m in t.getmembers():
        print(m.name, m.size, oct(m.mode), m.type, m.isfile(), m.isreg(), m.isdir(), m.issym(), m.islnk(), m.linkname, m.uname==t.getmembers()[0].uname, sorted(m.pax_headers))
for fmt in ('gnu','posix','ustar','pax'):
    for z,ext in (('z','.tar.gz'),('','.tar')):
        f = d/(fmt+ext)
        subprocess.run([TAR,'--format='+fmt,'--sort=name','-c'+z+'f',str(f),'-C',str(src),'.'],capture_output=True)
        with tarfile.open(f) as t:
            print(fmt, ext, len(t.getmembers()), t.getnames()==[m.name for m in t])
            show(t)
            print(t.extractfile('./a.txt').read(), t.extractfile('./link').read(), t.extractfile('./sub/up').readline(), t.extractfile('./sub'))
            print([l for l in t.extractfile(t.getmember('./sub/é.txt'))][0][:4])
            print(type(t.getmember('./sub/').mtime).__name__, t.name==str(f), t.mode)
            try: t.getmember('nope')
            except KeyError as e: print(e)
            try: t.extractfile('nope')
            except KeyError as e: print(e.args)
        out = d/('out-'+fmt+ext)
        with tarfile.open(fileobj=io.BytesIO(f.read_bytes())) as t:
            t.extractall(out, filter='data')
        for root, ds, fs in sorted(os.walk(out)):
            for n in sorted(ds+fs):
                p=os.path.join(root,n); s=os.lstat(p)
                print(os.path.relpath(p,out), oct(s.st_mode), s.st_size, None if stat.S_ISLNK(s.st_mode) else s.st_mtime if n!='src' and fmt!='x' and n in('a.txt','sub') else '', os.readlink(p) if stat.S_ISLNK(s.st_mode) else '')
g = d/'g'; g.mkdir()
subprocess.run('git init -q . && git -c user.name=a -c user.email=a@b commit -q --allow-empty -m x; echo hi > f; mkdir k; echo yo > k/h; git add . && git -c user.name=a -c user.email=a@b commit -qm y',shell=True,cwd=g)
data = subprocess.check_output(['git','archive','HEAD'],cwd=g)
with tarfile.open(fileobj=io.BytesIO(data)) as t:
    show(t); t.extractall(str(d/'gout'))
    m = t.getmember('k/h'); m.name = os.path.basename(m.name); t.extract(m, d/'flat'); t.extract('f', path=str(d/'flat'), filter='data')
print(sorted(str(p.relative_to(d)) for p in d.glob('*out/**/*')), sorted(os.listdir(d/'flat')))
with tarfile.open(d/'gnu.tar.gz','r:gz') as t:
    t.extractall(d/'some', members=[m for m in t if m.name.endswith('.txt')])
print(sorted(os.listdir(d/'some')))
try: tarfile.open(d/'missing.tgz')
except FileNotFoundError as e: print(e.errno, e.filename==str(d/'missing.tgz'))

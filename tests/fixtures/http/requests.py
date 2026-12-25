# urllib.request over HTTP: requests, responses, redirections and errors. Its argument is the server.
import hashlib
import json
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path
from urllib.request import Request, urlopen

site = sys.argv[1]
port = site.rsplit(":", 1)[1]


def show(text):
    print(str(text).replace(port, "PORT"))


def get(path, *args, **kw):
    return urlopen(site + path, *args, **kw)


# What is sent.
show(get("/echo").read().decode())
show(get("/echo#part").read())
show(get("/echo", b"a=1&b=2").read())
show(get("/echo", data=b"", timeout=5).read())
show(urlopen(url=site + "/echo", timeout=2.5).read())
plain = Request(site + "/echo")
print(plain.get_method(), plain.data, plain.headers, plain.type, plain.selector, plain.has_header("Accept"))
show((plain.full_url, plain.get_full_url(), plain.host))
request = Request(
    site + "/echo#top",
    data=json.dumps({"x": 1}).encode(),
    headers={"Content-Type": "application/json", "x-api-KEY": "k\xe9y", "user-agent": "tester/1.0", "X-Number": 5},
    method="PUT",
)
request.add_header("ACCEPT", "text/html, */*")
request.add_header("Accept", "x/y")
print(request.get_method(), request.data, request.headers, request.method, request.get_header("Accept"))
print(request.get_header("X-none"), request.get_header("X-none", 3), request.has_header("X-api-key"), request.has_header("x-API-key"))
show(request.full_url)
show(urlopen(request).read())
show(urlopen(request, timeout=9).read())
show(urlopen(Request(site + "/echo", method="POST")).read())
show(urlopen(Request(site + "/echo", method="DELETE")).read())
show(urlopen(Request(site + "/echo", headers={"Host": "other", "Connection": "keep-alive", "accept-encoding": "gzip"})).read())
show(urlopen(Request(site + "/echo", b"abc", {"content-length": "3", "content-type": "x/y"})).read())
request = Request(site + "/echo")
request.method = "PATCH"
show(urlopen(request).read())

# What comes back.
with get("/json") as response:
    print(response.status, response.code, response.getcode(), response.reason, response.msg, response.version)
    show(response.url)
    show(response.geturl())
    print(response.closed, response.isclosed(), response.readable())
    print(json.load(response))
    print(response.closed, response.isclosed(), response.read(), response.headers.get_content_charset())
print(response.closed, response.read(), response.status)
response = get("/lines")
headers = response.headers
print(headers["x-TWO"], headers["absent"], headers.get("X-two"), headers.get("absent"), headers.get("absent", 7))
print(headers.get_all("X-Two"), headers.get_all("absent"), headers.get_all("absent", []), len(headers))
print(headers.keys(), headers.values(), headers.items(), list(headers), "x-two" in headers, "no" in headers)
print(dict(headers), headers.get_content_type(), headers.get_content_charset(), response.info() is headers)
print(response.getheader("x-two"), response.getheader("no"), response.getheader("no", "d"), response.getheaders())
print(response.reason, [line for line in response], response.isclosed(), response.closed)
print(get("/lines").readlines(), get("/lines").readline(), len(get("/lines").read().splitlines()))
for path in ["/lines", "/chunks", "/old", "/empty", "/continue"]:
    print(path, get(path).read())
    response = get(path)
    parts = [response.read(3), response.read(0), response.readline(), response.read(1), response.readline(), response.isclosed()]
    print(parts, response.read(), response.isclosed(), response.read(), response.read(4), response.readline())
    print(list(get(path)), get(path).read(-1), get(path).read(None), get(path).read(1000))
    print(dict(get(path).headers), get(path).version, repr(get(path).reason))
large = get("/large").read()
print(len(large), sum(large), large[-4:])
response = get("/large")
count = 0
while part := response.read(65536):
    count += len(part)
print(count, response.isclosed())
response = urlopen(Request(site + "/json", method="HEAD"))
print(response.read(), response.status, response.headers["Content-Length"])

# Redirections.
response = get("/moved")
show(response.url)
show(response.read())
response = urlopen(Request(site + "/see", b"form", {"X-Kept": "1", "Content-Type": "a/b"}))
show(response.url)
show(response.read())

# Errors.
for path in ["/missing", "/broken", "/unnamed", "/other?x=1&y=%20#frag"]:
    try:
        get(path)
    except urllib.error.HTTPError as error:
        print(repr(error), error, error.args, error.code, error.status, error.reason, error.msg)
        show((error.url, error.filename, error.geturl()))
        print(error.headers.items(), error.hdrs is error.headers, error.headers.get("Retry-After"), error.getcode())
        print(error.read(), error.read(), isinstance(error, OSError), isinstance(error, urllib.error.URLError))
        print(type(error).__name__, error.errno)
        error.close()
try:
    get("/moved", b"data")
except urllib.error.HTTPError as error:
    print(error)
try:
    urlopen(Request(site + "/hop?to=caf%C3%A9%20x", b"data"))
except urllib.error.URLError as error:
    print(error, error.reason)
try:
    get("/slow", timeout=0.2)
except TimeoutError as error:
    print(repr(error), error.errno)
try:
    urlopen("http://127.0.0.1:1/")
except urllib.error.HTTPError:
    print("answered")
except urllib.error.URLError as error:
    print(repr(error), error, error.args, repr(error.reason), error.reason.errno, repr(error.__context__), error.__cause__)
    print(isinstance(error.reason, ConnectionRefusedError), type(error).__name__, error.errno)
for attempt in range(3):
    try:
        print(get("/missing" if attempt < 2 else "/json").status)
    except Exception as error:
        print(attempt, f"{type(error).__name__}: {error}")

# To a file.
with tempfile.TemporaryDirectory() as folder:
    target = Path(folder) / "answer"
    for path in ["/large", "/lines", "/chunks", "/empty", "/moved"]:
        name, headers = urllib.request.urlretrieve(site + path, target)
        print(name is target, headers.get("Content-Type"))
        show(hashlib.sha256(target.read_bytes()).hexdigest() if path == "/large" else target.read_bytes())
    print(urllib.request.urlretrieve(site + "/echo", folder + "/sent", data=b"a=1")[0] == folder + "/sent")
    show(Path(folder, "sent").read_text())
    try:
        urllib.request.urlretrieve(site + "/missing", folder + "/none")
    except urllib.error.HTTPError as error:
        print(error, Path(folder, "none").exists())

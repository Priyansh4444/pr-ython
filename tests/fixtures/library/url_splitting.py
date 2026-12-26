"""urllib.parse splitting, joining and result tuples, including edge cases."""

import copy
from urllib.parse import (
    DefragResult,
    DefragResultBytes,
    ParseResult,
    ParseResultBytes,
    SplitResult,
    SplitResultBytes,
    urldefrag,
    urljoin,
    urlparse,
    urlsplit,
    urlunparse,
    urlunsplit,
)
import urllib.parse


def show(label, function):
    try:
        print(label, repr(function()))
    except Exception as error:
        print(label, type(error).__name__ + ":", error)


cases = [
    "",
    "http://x",
    "HTTP://Example.COM:80/a?b#c",
    "https://user:pw@Example.com:8443/a/b;p?q=1&r=%20x#frag",
    "//x/y",
    "/a;b",
    "mailto:a@b",
    "file:///tmp/x",
    "ws://x/y",
    "svn+ssh://x/y",
    "://x",
    ":foo",
    "#",
    "  http://x",
    "\thttp://x",
    "ht\ttp://x/y",
    "http://x/y ",
    "1http://x",
    "http://[::1]:80/x",
    "http://[::1]/",
    "http://[::ffff:192.0.2.1]/",
    "http://[fe80::1%eth0]:8080/",
    "http://[v1.x]/",
    "http://exämple.com/",
    "http://x/é",
    "http://u:p@[::1]:9/z",
    "http://user:@host/",
    "http://@host/",
    "http://host:80:90/",
    "http://a:/",
    "http://a:080/",
    "http://[::1%25eth]/",
]
for url in cases:
    show("split " + repr(url), lambda url=url: urlsplit(url))
    show("parse " + repr(url), lambda url=url: urlparse(url))
    encoded = url.encode("ascii", "replace") if url.isascii() else url.encode("utf-8")
    show("splitb " + repr(url), lambda encoded=encoded: urlsplit(encoded))

for bad in [
    "http://[::1",
    "http://[::1]x/",
    "http://x[::1]/",
    "http://[192.0.2.1]/",
    "http://[]/",
    "http://[v]/",
    "http://[:::]",
    "http://[1:2:3:4:5:6:7:8:9]/",
    "http://[v1.]/",
    "http://[1:2:3:4:5:6:7]/",
    "http://[1::2::3]/",
    "http://[:1]/",
    "http://[1:]/",
    "http://[fe80::1%]/",
    "http://example\u2100.com/",
    "http://example\uff1acom/",
    "http://\uff20example.com/",
]:
    show("bad " + repr(bad), lambda bad=bad: urlsplit(bad))

hosts = [
    "::1",
    "::",
    "1::2",
    "1:2:3:4:5:6:7:8",
    "::ffff:192.0.2.1",
    "::1.2.3.4",
    "12345::",
    "::12345",
    "1::2:",
    "fe80::1%eth0%2",
    "::1%",
    "v1.a",
    "V7.abc",
    "fe80::1%25",
]
for host in hosts:
    show("v6 " + host, lambda host=host: urlsplit(f"http://[{host}]/x"))

parsed = urlparse("https://user:pw@Example.com:8443/a/b;p?q=1&r=%20x#frag")
print(
    "attrs",
    parsed.scheme,
    parsed.netloc,
    parsed.path,
    parsed.params,
    parsed.query,
    parsed.fragment,
    parsed.hostname,
    parsed.port,
    parsed.username,
    parsed.password,
)
print("geturl", parsed.geturl(), urlsplit(parsed.geturl()).geturl(), urldefrag(parsed.geturl()).geturl())
print("tuple", tuple(parsed), len(parsed), parsed[1], isinstance(parsed, tuple), parsed == urlparse(parsed.geturl()))
print("replace", parsed._replace(query="z=1").geturl())
print("asdict", parsed._asdict())
print("fields", parsed._fields, type(parsed).__name__, type(parsed).__module__)
print("encode", parsed.encode(), parsed.encode().decode())
print("copy", copy.copy(parsed), copy.deepcopy(parsed))
print("hash", hash(parsed) == hash(urlparse(parsed.geturl())))
print("keep", parsed._keep_empty, urlsplit("http://x", missing_as_none=True)._keep_empty)
print("keep1", urlsplit("http://x", missing_as_none=1)._keep_empty)

for base, rel in [
    ("http://a/b/c/d;p?q", item)
    for item in ("g:h", "g", "./g", "g/", "/g", "//g", "?y", "g?y", "#s", "..", "../../g", "", "http:g")
]:
    print("join", repr(rel), urljoin(base, rel))
print("join mailto", urljoin("mailto:a@b", "c@d"))
print("join bytes", urljoin(b"http://a/b/c", b"../d"))
print("join empty", urljoin("", "http://x"), urljoin("http://x", ""), urljoin(None, "http://x"), urljoin(0, "x"))
print("join bytearray", urljoin(bytearray(b"http://a/b"), bytearray(b"c")))
print("join dots", urljoin("http://a/b/c/d", "../../../g"), urljoin("http://a/b/c", "/./g/../h"))
print("join abs", urljoin("http://a/b/c", "http://x/y"), urljoin("http://a/b", "https://x/y"))
print("join query", urljoin("http://a/b?c", "?d"), urljoin("http://a/b?c", "#d"), urljoin("http://a", "b"))

print("unsplit", urlunsplit(("http", "x.y", "/p", "", "")), urlunparse(("http", "x.y", "/p", "", "a=b", "")))
print("unsplit none", urlunsplit(("http", None, "/p", None, None)))
print("unsplit bytes", urlunsplit((b"http", b"", b"/p", b"", b"")))
print("unsplit mixed empty", urlunsplit((b"", "x", "/p", "", "")))
print("unsplit keep constructed", urlunsplit(SplitResult("http", "x", "/p", "", ""), keep_empty=True))
print("unsplit result", urlunsplit(urlsplit("http://x")))
print("unparse params", urlunparse(urlparse("http://a/b;c")))
print("unsplit string", urlunsplit("abcde"))

print("defrag", urldefrag("https://x#f"), urldefrag("http://x"), urldefrag(" http://x"), urldefrag(" http://x#f"))
print("defrag bytes", urldefrag(b"http://x#f"), urldefrag(b"http://x#f").geturl())
print("defrag none", urldefrag("http://x", missing_as_none=True), urldefrag("http://x#", missing_as_none=True).geturl())

show("None", lambda: urlsplit(None))
show("b''", lambda: urlsplit(b""))
show("0", lambda: urlsplit(0))
show("1", lambda: urlsplit(1))
show("False", lambda: urlsplit(False))
show("True", lambda: urlsplit(True))
show("mix", lambda: urlsplit(b"http://x", scheme="http"))
show("scheme b''", lambda: urlsplit("x", scheme=b""))
show("scheme 0", lambda: urlsplit("x", scheme=0))
show("0 scheme http", lambda: urlsplit(0, scheme="http"))
show("empty scheme bytes", lambda: urlsplit("", scheme=b"http"))
show("bytes empty scheme str", lambda: urlsplit(b"http://x", scheme=""))
show("bytearray parse", lambda: urlparse(bytearray(b"http://x/y")))
show("bytearray split", lambda: urlsplit(bytearray(b"http://x")))
show("list split", lambda: urlsplit(["http://x"]))
show("bytes decode fail", lambda: urlsplit(b"http://x/\xff"))
show("no args", lambda: urlsplit())
show("extra", lambda: urlsplit("a", "b", True, True))
show("kw foo", lambda: urlsplit("x", foo=1))
show("unsplit 4", lambda: urlunsplit(("a", "b", "c", "d")))
show("unsplit 6", lambda: urlunsplit(("a", "b", "c", "d", "e", "f")))
show("unparse 5", lambda: urlunparse(("a", "b", "c", "d", "e")))
show("unparse 7", lambda: urlunparse(("a",) * 7))
show("port bad", lambda: urlsplit("http://a:99999/").port)
show("port xx", lambda: urlsplit("http://a:xx/").port)
show("port huge", lambda: urlsplit("http://a:999999999999999999999/").port)
show("port unicode", lambda: urlsplit("http://a:８０/").port)
show("bytes port xx", lambda: urlsplit(b"http://x:xx/").port)
show("keep constructed", lambda: getattr(SplitResult("http", "x", "/p", "", ""), "_keep_empty"))
show("unsplit keep false result", lambda: urlunsplit(urlsplit("http://x"), keep_empty=True))
show("allow 0", lambda: urlsplit("http://x#f", allow_fragments=0))
show("allow None", lambda: urlsplit("http://x#f", None, None))
show("scheme HTTP arg", lambda: urlsplit("//x", scheme=" HTTP "))
show("kw url", lambda: urlsplit(url="http://x", missing_as_none=True))
show("join kw", lambda: urljoin(url="/b", base="http://a/"))
show("defrag kw", lambda: urldefrag(url="x"))
show("nonascii bytes", lambda: urlsplit(b"http://x/\xff"))
show("hostname zone", lambda: urlsplit("http://[fe80::1%tESt]:80/").hostname)
show("bytes hostname", lambda: urlsplit(b"http://Example.COM/").hostname)
show("clear", lambda: urllib.parse.clear_cache())
show("uses", lambda: ("http" in urllib.parse.uses_netloc, urllib.parse.scheme_chars[:3], urllib.parse.uses_relative[0]))
show("construct bytes", lambda: SplitResultBytes(b"http", b"x", b"/", b"", b"").geturl())
show(
    "classes",
    lambda: (SplitResult, ParseResult, DefragResult, SplitResultBytes, ParseResultBytes, DefragResultBytes),
)


class Sub(SplitResult):
    pass


show("subclass", lambda: isinstance(urlsplit("http://x"), SplitResult))
show("subclass make", lambda: Sub("http", "x", "/", "", "").geturl())
show("subclass host", lambda: Sub("http", "Example.COM", "/", "", "").hostname)

print("done")

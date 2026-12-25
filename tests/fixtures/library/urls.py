from urllib.parse import urlparse
print(urlparse("http://[::1]:80/x").port)
from urllib.parse import urlparse, urlsplit, urljoin, parse_qs, urlunsplit, urlunparse, urldefrag, quote
import urllib.parse
u = "https://user:pw@Example.com:8443/a/b;p?q=1&r=%20x#frag"
p = urlparse(u)
print(p); print(p.scheme, p.netloc, p.path, p.params, p.query, p.fragment, p.hostname, p.port, p.username, p.password)
s = urlsplit(u)
print(s, s.geturl(), s[1], tuple(s), len(s))
print(p._replace(query="z=1").geturl(), s._replace(scheme="http").geturl())
for a, b in [("http://a/b/c/d;p?q", x) for x in ("g:h", "g", "./g", "g/", "/g", "//g", "?y", "g?y", "#s", "..", "../../g", "", "http:g")]:
    print(urljoin(a, b))
print(urlunsplit(("http", "x.y", "/p", "", "")), urlunparse(("http", "x.y", "/p", "", "a=b", "")))
print(urldefrag(u), urldefrag(u).url)
print(parse_qs(s.query), quote(s.path), urllib.parse.urlparse("x").path)
for bad in ("http://[::1", "http://a:99999/"):
    try: print(urlsplit(bad).port)
    except ValueError as e: print(type(e).__name__, e)
print(urlparse(""), bool(urlparse("//x").scheme), urlparse("mailto:a@b"), isinstance(p, tuple))
scheme, netloc, *rest = p
print(scheme, netloc, rest, p == urlparse(u), {p: 1}[p])
print(urlparse(b"http://x/y"))

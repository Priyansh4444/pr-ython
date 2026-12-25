import urllib.request
for u in ("data:,hello%20w","data:text/html;charset=utf-8,<b>é","data:;base64,aGVsbG8=","data:image/png;base64,aGVsbG8gd29ybGQK"):
    with urllib.request.urlopen(u) as r:
        print(r.status, r.headers.get('Content-Type'), r.headers['content-length'], r.info().get_content_type(), r.geturl(), r.getcode())
        print(r.read(3), r.read())
r=urllib.request.urlopen("data:,a%0Ab%0A", timeout=3)
print(list(r), r.headers.get_content_charset())
# A proxy does not matter for data that is not sent.
import os
os.environ["http_proxy"] = "http://127.0.0.1:1"
print(urllib.request.urlopen("data:,here").read())

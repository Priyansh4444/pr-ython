# urllib.request over HTTPS. Its argument is the server.
import json
import sys
import urllib.error
import urllib.request

site = sys.argv[1]
for path in ["/json", "/chunks", "/old", "/lines"]:
    with urllib.request.urlopen(site + path, timeout=10) as response:
        print(response.status, response.read())
print(json.load(urllib.request.urlopen(site + "/json")))
print(len(urllib.request.urlopen(site + "/large").read()))
print(urllib.request.urlopen(site + "/echo", b"x" * 100000).read().count(b"x"))
try:
    urllib.request.urlopen(site + "/missing")
except urllib.error.HTTPError as error:
    print(error, error.read())
try:
    urllib.request.urlopen(site + "/slow", timeout=0.2)
except TimeoutError as error:
    print(repr(error))

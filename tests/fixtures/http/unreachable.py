# The tracebacks of a server that is not there, by address over HTTP, and by name over HTTPS.
import time
import urllib.request

time.sleep(0)
try:
    urllib.request.urlopen("http://127.0.0.1:1/x", timeout=3)
finally:
    urllib.request.urlopen("https://nowhere.invalid/")

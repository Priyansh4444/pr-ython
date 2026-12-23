# The traceback of a page that is not there, after something that keeps the program from CPython.
import sys
import time
import urllib.request

time.sleep(0)
urllib.request.urlopen(sys.argv[1] + "/missing")

# What programs ask about the interpreter, and old names.
from __future__ import absolute_import, division, print_function, unicode_literals
import os
import subprocess
import sys

print(os.path.isabs(sys.executable), os.path.basename(sys.executable).startswith("python"))
print(subprocess.run([sys.executable, "-c", "import sys; print(sys.executable)"], capture_output=True, text=True).stdout.strip() == sys.executable)
try:
    open("/does/not/exist")
except IOError as error:
    print(type(error).__name__, IOError, EnvironmentError is OSError)

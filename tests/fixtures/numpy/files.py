"""Arrays in files and archives."""

import base64
import os
import tempfile

import numpy as np

# The table twice, as `savez_compressed` writes it.
ARCHIVE = (
    "UEsDBBQAAAAIAAAAIVBP6QAqVQAAAJgAAAAFAAAAYS5ucHmb7BfqGxDJyFDGUK2eklqcXKRupaBuk2airqOgnpZfVFKUmBefX5SS"
    "ChJ3S8wpTgWKF2ckFqQC+RpGOgrGmjoKtQpkAy4GMGiwBxIOQATEDUC8wAEAUEsDBBQAAAAIAAAAIVBP6QAqVQAAAJgAAAAFAAAA"
    "Yi5ucHmb7BfqGxDJyFDGUK2eklqcXKRupaBuk2airqOgnpZfVFKUmBefX5SSChJ3S8wpTgWKF2ckFqQC+RpGOgrGmjoKtQpkAy4G"
    "MGiwBxIOQATEDUC8wAEAUEsBAhQDFAAAAAgAAAAhUE/pACpVAAAAmAAAAAUAAAAAAAAAAAAAAIABAAAAAGEubnB5UEsBAhQDFAAA"
    "AAgAAAAhUE/pACpVAAAAmAAAAAUAAAAAAAAAAAAAAIABeAAAAGIubnB5UEsFBgAAAAACAAIAZgAAAPAAAAAAAA=="
)

with tempfile.TemporaryDirectory() as folder:
    path = os.path.join(folder, "table.npy")
    header = b"{'descr': '<f4', 'fortran_order': False, 'shape': (2, 3), }"
    header += b" " * (117 - len(header)) + b"\n"
    with open(path, "wb") as file:
        file.write(b"\x93NUMPY\x01\x00" + len(header).to_bytes(2, "little") + header + np.arange(6, dtype=np.float32).tobytes())
    table = np.load(path)
    print(table, table.dtype)
    with open(os.path.join(folder, "both.npz"), "wb") as file:
        file.write(base64.b64decode(ARCHIVE))
    both = np.load(os.path.join(folder, "both.npz"))
    print(sorted(both.files), both["a"], both["b"].sum())
    raw = os.path.join(folder, "raw")
    np.arange(5, dtype=np.uint16).tofile(raw)
    print(np.fromfile(raw, dtype=np.uint16))

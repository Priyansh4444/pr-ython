# %% read_lines
count = 0
with open("log.txt") as file:
    for number, line in enumerate(file, 1):
        if "ERROR" in line:
            count += number
print(count)
# %% write_lines
with open("out.txt", "w") as file:
    for i in range(200_000):
        file.write(f"{i}\t{i * i}\n")
import os
print(os.path.getsize("out.txt"))
# %% read_binary_chunks
total = 0
with open("log.txt", "rb") as file:
    while chunk := file.read(4_096):
        total += len(chunk) + chunk[0]
print(total)
# %% glob_and_read
from pathlib import Path
total = 0
for path in sorted(Path("tree").rglob("*.py")):
    total += path.read_text().count("import")
print(total)
# %% os_walk
import os
total = 0
for directory, names, files in os.walk("tree"):
    names.sort()
    for name in files:
        total += os.stat(os.path.join(directory, name)).st_size
print(total)
# %% edit_files
from pathlib import Path
import re
for path in sorted(Path("tree").rglob("*.txt"))[:200]:
    text = path.read_text()
    path.write_text(re.sub(r"value", "value", text))
print("done")
# %% path_operations
from pathlib import Path
import os
total = 0
for i in range(30_000):
    path = Path("/a/b") / f"c{i}.tar.gz"
    total += len(path.stem) + len(path.suffix) + len(os.path.basename(str(path.parent)))
print(total)
# %% temporary_directory
import os, shutil, tempfile
with tempfile.TemporaryDirectory() as work:
    for i in range(200):
        with open(os.path.join(work, f"{i}.txt"), "w") as file:
            file.write("x" * i)
    shutil.copytree(work, work + "-copy")
    print(len(os.listdir(work + "-copy")))
    shutil.rmtree(work + "-copy")
# %% archives
import io, tarfile, zipfile
data = io.BytesIO()
with zipfile.ZipFile(data, "w", zipfile.ZIP_DEFLATED) as archive:
    for i in range(300):
        archive.writestr(f"{i}.txt", f"line {i}\n" * 100)
with zipfile.ZipFile(data) as archive:
    print(sum(len(archive.read(name)) for name in archive.namelist()))
# %% tar_archive
import io, tarfile
data = io.BytesIO()
with tarfile.open(fileobj=data, mode="w:gz") as archive:
    archive.add("tree")
data.seek(0)
with tarfile.open(fileobj=data) as archive:
    print(len(archive.getmembers()))
# %% subprocess_run
import subprocess
total = 0
for i in range(20):
    total += len(subprocess.run(["echo", str(i)], capture_output=True, text=True).stdout)
print(total)

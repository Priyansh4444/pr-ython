import hashlib

with open("data", "wb") as f:
    f.write(bytes(range(256)) * 700)
for digest in ["md5", "sha1", "sha256", "sha512", hashlib.sha256]:
    with open("data", "rb") as f:
        f.read(100)
        result = hashlib.file_digest(f, digest)
        print(result.name, result.hexdigest(), f.read(1))

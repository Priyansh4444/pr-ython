"""`uuid` and `wave` run from the library's source."""
import uuid, hashlib
u = uuid.UUID(bytes=hashlib.md5(b"OfflinePlayer:x").digest(), version=3)
print(u, u.hex, repr(u), u.int, u.version, u.variant, u.fields, u.urn)
print(uuid.UUID("12345678-1234-5678-1234-567812345678"), uuid.NAMESPACE_DNS)
print(uuid.uuid3(uuid.NAMESPACE_DNS, "python.org"), uuid.uuid5(uuid.NAMESPACE_URL, "x"))
print(len(str(uuid.uuid4())), uuid.uuid4().version, uuid.uuid4() != uuid.uuid4())
print(len({uuid.uuid4() for _ in range(5)}), sorted([u, uuid.NAMESPACE_DNS]))
try: uuid.UUID("x")
except ValueError as e: print(e)
print(uuid.uuid7().version)
import wave, struct, tempfile, os
p = os.path.join(tempfile.mkdtemp(), "a.wav")
with wave.open(p, "wb") as w:
    w.setnchannels(2); w.setsampwidth(2); w.setframerate(44100)
    w.writeframes(struct.pack("<8h", *range(8)))
with wave.open(p, "rb") as w:
    print(w.getnchannels(), w.getsampwidth(), w.getframerate(), w.getnframes(), w.getparams(), w.readframes(2), w.tell())
    w.rewind(); print(w.readframes(100))
print(open(p, "rb").read())

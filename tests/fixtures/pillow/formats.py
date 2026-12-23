"""PNG files of every kind, made here byte by byte, and what Pillow reads from them."""
import hashlib
import struct
import tempfile
import zlib
from pathlib import Path

from PIL import Image


def chunk(name, data):
    return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


def stored(data):
    """A zlib stream without compression."""
    out = b"\x78\x01"
    for start in range(0, len(data), 60000):
        part = data[start : start + 60000]
        last = start + 60000 >= len(data)
        out += struct.pack("<BHH", last, len(part), len(part) ^ 0xFFFF) + part
    first, second = 1, 0
    for byte in data:
        first = (first + byte) % 65521
        second = (second + first) % 65521
    return out + struct.pack(">I", second << 16 | first)


def png(width, height, depth, colours, extra=(), late=(), split=0):
    samples = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[colours]
    stride = (width * samples * depth + 7) // 8
    rows = b""
    state = 3
    for y in range(height):
        row = bytes((x * 5 + y * 11 + (x * y) % 13) % 256 for x in range(stride))
        rows += bytes([y % 5]) + row
    data = stored(rows)
    parts = [data[start : start + split] for start in range(0, len(data), split)] if split else [data]
    out = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, depth, colours, 0, 0, 0))
    for name, content in extra:
        out += chunk(name, content)
    for part in parts:
        out += chunk(b"IDAT", part)
    for name, content in late:
        out += chunk(name, content)
    return out + chunk(b"IEND", b"")


def palette(count):
    return b"".join(bytes([i * 3 % 256, 255 - i, i * 7 % 256]) for i in range(count))


def digest(image):
    return hashlib.sha256(image.tobytes()).hexdigest()[:16] if image.mode != "1" else image.getbbox()


with tempfile.TemporaryDirectory() as directory:
    path = Path(directory, "image.png")

    def read(label, data):
        path.write_bytes(data)
        image = Image.open(path)
        print(label, image.mode, image.size, image.info)
        print("  ", digest(image), image.info)
        return image

    for depth, colours in [(1, 0), (2, 0), (4, 0), (8, 0), (8, 2), (16, 2), (8, 4), (8, 6), (16, 6)]:
        for size in [(1, 1), (17, 9), (64, 40)]:
            image = read(f"depth {depth} colours {colours}", png(*size, depth, colours, split=977))
            for mode in ["L", "RGB", "RGBA"]:
                print("  ", mode, digest(image.convert(mode)))
    for depth in [1, 2, 4, 8]:
        count = 1 << depth
        for clear in [None, bytes([0]), b"\xff\0\xff"[:count], bytes(range(count)), bytes([9, 0])]:
            extra = [(b"PLTE", palette(count))] + ([(b"tRNS", clear)] if clear is not None else [])
            image = read(f"palette {depth} {clear and clear[:4]}", png(31, 9, depth, 3, extra))
            print("  ", digest(image.convert("RGBA")), image.convert("RGBA").info)
            if not isinstance(image.info.get("transparency"), bytes):
                for mode in ["RGB", "L"]:
                    converted = image.convert(mode)
                    print("  ", mode, digest(converted), converted.info)
            small = image.crop((1, 1, 20, 8)).resize((11, 5))
            print("  ", small.mode, digest(small), small.getpixel((3, 3)), small.info)
            image.save(Path(directory, "again.png"))
            print("  ", hashlib.sha256(Path(directory, "again.png").read_bytes()).hexdigest())
            if clear is None:
                small.thumbnail((4, 4))
                print("  ", small.size, digest(small))
    clear = read("clear grey", png(20, 20, 8, 0, [(b"tRNS", b"\0\x21")]))
    print(digest(clear.convert("RGBA")), digest(clear.convert("LA")), clear.convert("RGB").info, clear.convert("LA").info)
    clear.save(Path(directory, "again.png"))
    print(Image.open(Path(directory, "again.png")).info)
    clear = read("clear colour", png(20, 20, 8, 2, [(b"tRNS", b"\0\0\0\5\0\12")]))
    print(digest(clear.convert("RGBA")), clear.convert("L").info, clear.resize((5, 5)).info, clear.convert("RGBA").info)
    clear.crop((0, 0, 3, 3)).save(Path(directory, "again.png"))
    print(Path(directory, "again.png").read_bytes())
    extra = [
        (b"gAMA", struct.pack(">I", 45455)),
        (b"cHRM", struct.pack(">8I", 31270, 32900, 64000, 33000, 30000, 60000, 15000, 6000)),
        (b"sRGB", b"\1"),
        (b"pHYs", struct.pack(">IIB", 2835, 5669, 1)),
        (b"tEXt", b"Title\0caf\xe9"),
        (b"tEXt", b"Software\0here"),
        (b"bKGD", b"\0\1\0\2\0\3"),
        (b"zTXt", b"Long\0\0" + stored(b"text " * 9)),
        (b"iCCP", b"name\0\0" + stored(b"profile")),
    ]
    late = [(b"tIME", b"\x07\xe9\1\2\3\4\5"), (b"tEXt", b"Late\0after the pixels")]
    image = read("chunks", png(5, 5, 8, 2, extra, late))
    print(image.copy().info == image.info, image.resize((2, 2)).info.get("dpi"))
    print(read("aspect", png(5, 5, 8, 2, [(b"pHYs", struct.pack(">IIB", 3, 2, 0))])).info["aspect"])

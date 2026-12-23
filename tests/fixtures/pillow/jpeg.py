"""JPEG files: what Pillow reads from them, and the bytes that it writes."""
import base64
import hashlib
import io
import tempfile
from pathlib import Path

from PIL import Image

# Files of kinds that are only read natively: in several scans, with restarts, or with other colours or tables.
FILES = {
    "progressive 4:2:0": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAoHBwgHBgoICAgLCgoLDhgQDg0NDh0VFhEYIx8lJCIfIiEmKzcvJik0KSEiMEExNDk7Pj4+JS5ESUM8
SDc9Pjv/2wBDAQoLCw4NDhwQEBw7KCIoOzs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozs7Ozv/wgARCAAVACUD
ASIAAhEBAxEB/8QAGQABAQADAQAAAAAAAAAAAAAAAAUCAwQG/8QAFwEBAQEBAAAAAAAAAAAAAAAABAMFBv/aAAwDAQACEAMQAAAB85SypPnjWw0E
TIcq5q1MCTXCG7HQCc//AP/EABoQAAMBAQEBAAAAAAAAAAAAAAACAwEEIRL/2gAIAQEAAQUCRBEJzJTO7p2tZzEQnM6r5iqv0IviLh1V2SP4qL5/
/8QAHxEAAgECBwAAAAAAAAAAAAAAAQIAAwQQERIiMkHR/9oACAEDAQE/AVeUwahyEa7fVsYgQTjYkjv3D//EAB0RAAEEAwEBAAAAAAAAAAAAAAEA
AgMSBBEigcH/2gAIAQIBAT8Bx5uNKUmR2gm0YKrGcaefSoxyE89L/8QAIRAAAQIEBwAAAAAAAAAAAAAAAQIRAAMQICEiQVFhcrH/2gAIAQEABj8C
saWcqeLDLQezeQ5qlKMCrWAN6f/EAB4QAAIBBQADAAAAAAAAAAAAAAABIRARMVFhcbHx/9oACAEBAAE/IZ1BxOBiE20x7HsI06DmkZ6Bl2ZiLnqg
zcHtJfSI+Qs//9oADAMBAAIAAwAAABDpk3/8P//EAB8RAQABBAEFAAAAAAAAAAAAAAEAITFBUYERYZGx8P/aAAgBAwEBPxCPms6Nw6MABSnGd943
7iONtzuz1SK9Z//EAB8RAQACAQMFAAAAAAAAAAAAAAEAESEQQbExcYGh8P/aAAgBAgEBPxB+t9jT2DgMdoml7OHgDxCG3b9XUS2Z/8QAIRABAQAC
AgEEAwAAAAAAAAAAAREAITFhQVFxgZEQseH/2gAIAQEAAT8QUIQz05X49MvGj3M2GNmmSyKOBSFWnR8TQ3E0iFiPx+95eS0vGbDWPuJVRIG9n144
nlCJKteusKgtiHHn+GVGsbDRoeEs7fLx77CDtOromvtPr8X/AP/Z
""",
    "progressive 4:4:4": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAEBAQEBAQEBAQEBAQECAgMCAgICAgQDAwIDBQQFBQUEBAQFBgcGBQUHBgQEBgkGBwgICAgIBQYJCgkI
CgcICAj/2wBDAQEBAQICAgQCAgQIBQQFCAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgICAj/wgARCAAJABID
AREAAhEBAxEB/8QAFgABAQEAAAAAAAAAAAAAAAAACAcJ/8QAFwEAAwEAAAAAAAAAAAAAAAAABQcIBv/aAAwDAQACEAMQAAAByzrMEqH/AKi2Kg8T
5nTK0rA/cV+d/8QAGRABAAMBAQAAAAAAAAAAAAAABQECMQAi/9oACAEBAAEFAhh6TckLqh+SsK2M/8QAIREAAQEIAwEAAAAAAAAAAAAAAQACBAUR
ITFh0RVRcrL/2gAIAQMBAT8Bdn9oMkzlmuz2dVCcYtlcqofce2fkKH2QX//EACoRAAIBAQUGBwEAAAAAAAAAAAECAxIABAUREwYHISIxMjRBUnF1
obTR/9oACAECAQE/Ad0W8O5TT3WJAspVHXSzhBLCiQyKNKHOQNBDTW8hbUDiUG7zZYzi9F3IoCczHl49WJq6LzNnU3DuLcW7iceb1fTW2L8HL8Re
v1TW2h8vf+Wk7jb/xAAhEAABAgQHAAAAAAAAAAAAAAABAAIDIUHwEhMiI3Shsv/aAAgBAQAGPwKCMsOkRhldBYTdoNnRDT0jxX+imIL/xAAeEAAB
BAIDAQAAAAAAAAAAAAABABEhMUGhEFFxkf/aAAgBAQABPyESCxmJMFxAl++7kmBMOP1fqLaoZcMtkLXX/9oADAMBAAIAAwAAABAstz//xAAcEQEA
AgIDAQAAAAAAAAAAAAABETEAIUFhsRD/2gAIAQMBAT8QUCCjwAyA8ESQERGKZL6L6DXOijqKrDS/Pljwypn/xAAdEQEBAAEEAwAAAAAAAAAAAAAB
EQAhMXGhEFGB/9oACAECAQE/EJRyw3hKweESjhrnoEB19Y0LU1ncrnf9OxjyaevDbZw57Dn/xAAeEAEAAQQCAwAAAAAAAAAAAAABEQAhMWEQQaGx
8P/aAAgBAQABPxCMPwoGKV+1Syi9GHSiADMpyC6ZdrdzWQ3do4Efe1XjfVf/2Q==
""",
    "progressive grey": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAUDBAQEAwUEBAQFBQUGBwwIBwcHBw8LCwkMEQ8SEhEPERETFhwXExQaFRERGCEYGh0dHx8fExciJCIe
JBweHx7/wgALCAARACEBAREA/8QAGQABAAIDAAAAAAAAAAAAAAAABgQHAAMF/90ABAAD/9oACAEBAAAAAa5SI//QX5Wf/9Hcjgf/0iyfu//Tf1NB
/8QAHRAAAwACAgMAAAAAAAAAAAAAAAMEAgUUFSEyNP/aAAgBAQABBQKdHmdJMg//0I0HY64Qg//RQgmQbizHBf8A/9LkuJPWY//TmGfIf//EACIQ
AAIABQMFAAAAAAAAAAAAAAABAgMQIYEEETMykaKxsv/aAAgBAQAGPwJbJV//0Dn8GXP/0VakWmkt25Wvk//S6ZfYyZP/0yLHun//xAAiEAABAwIG
AwAAAAAAAAAAAAABABEhMVEQYXGx0fCBkfH/2gAIAQEAAT8hdeF33QWDTmqUL//QoQuvhRyxChi9LL//0RgMYNFShHKy42YE8vV1/9L6znDU+W6/
/9NOtkw//9oACAEBAAAAEL//0F//0Z//0l//01//xAAiEAACAgEDBAMAAAAAAAAAAAABEQAxIUFRYRCBofBxwdH/2gAIAQEAAT8QWCgNBYN00BC/
HCjsG7Xn3EUVn//QzCPHoOY29BoyOKc9tcT/0RRtgwT4mSntBXzJQgYg6k7CEmbAf//SjK/1QlHrlP/TqPn6ng9B/9k=
""",
    "restarts": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA0JCgsKCA0LCgsODg0PEyAVExISEyccHhcgLikxMC4pLSwzOko+MzZGNywtQFdBRkxOUlNSMj5aYVpQ
YEpRUk//2wBDAQ4ODhMREyYVFSZPNS01T09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT0//wAARCAATADID
ASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKB
kaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZ
mqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQF
BgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5
OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX
2Nna4uPk5ebn6Onq8vP09fb3+Pn6/90ABAAE/9oADAMBAAIRAxEAPwDirO1zgY+bP+cH8K3Laz5HFOtbQEjLEcdfTFbltadPlr18Di70Wm/6/r+t
zGFYjs7TpxXR6facjio7O06cVT8Q6okUD2NqzErkzsnoByn19fy9a83EylXnyRO6gpVpcq+b7I5zxXqf9r6pHbwHNrb/AHPlwSSBk/57Y4zmrWj2
nK8Vl2EDTTGRx8zHJrW1aX7HpQgT/W3WUHHRf4j09Dj8fapxK5YxoU/67s8nEVPrNfkhs9F6f1qyKTxSiSMsVh5iKSFfzcbh2ONvFFZq2nyj5e1F
cnsMP2/FnpfUcL/L+L/zP//QSzVTMoKjFb1uq8cUUUssf+zTfn+iPMjuifVpZLbQrma3YxyAKAy9RlgD+hribr5bJQOjOAffqf6UUV3YVe7fz/Q9
/D6ZbVa31/JF3S0XI4qlqzGTxDKr8iJUVOOg2g/zJoorln/Ffo/0PEy3+O/T9UX1Vdo4HSiiivJbZ6x//9k=
""",
    "restarts 4:2:2": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA0JCgsKCA0LCgsODg0PEyAVExISEyccHhcgLikxMC4pLSwzOko+MzZGNywtQFdBRkxOUlNSMj5aYVpQ
YEpRUk//2wBDAQ4ODhMREyYVFSZPNS01T09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT0//wAARCAASACkD
ASEAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKB
kaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZ
mqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQF
BgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5
OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX
2Nna4uPk5ebn6Onq8vP09fb3+Pn6/90ABAAC/9oADAMBAAIRAxEAPwDi7S1XIXaT0ratbTp3r38HWi6Xu300+7s7/gtNeooTNuytOnFdHp9pyOK8
fMKmjOjn0P/QoeK9T/tfVI7eA5tbb7ny4JJAyf8APbHGc1Q+yH0rpjH2NKEF2/MwxsuWs4dtPn1/G5YtbXnceBkcAe//ANetu1tBgEAYrbB4hOm1
fXt29P8AP5dDOEj/0d+ztORxVTxDqkcUD2Nq7EqCbhk9AOU+vr+XrVuPta1uiOnAR56qk9o6v5HJWMDTTGV/vMcmtr7IfSrxVS07I+fr1nObk92f
/9JtgAZGBHBHStqz5RCeuBVYBv2Efn+a/wAzzYGlOSml3boSrLA5VhwQdp5FcJKB/Z0nA7fzFdWGS1fmj6DA/wC5V35P8mf/06+lgccVu4HpWWL/
AIh8/U3P/9k=
""",
    "colours": """
/9j/7gAOQWRvYmUAZAAAAAAA/9sAQwAGBAUGBQQGBgUGBwcGCAoQCgoJCQoUDg8MEBcUGBgXFBYWGh0lHxobIxwWFiAsICMmJykqKRkfLTAtKDAl
KCko/8AAEQgAEQAUA1IRAEcRAEIRAP/EAB8AAAEFAQEBAQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUS
ITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYXGBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SF
hoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrCw8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/aAAwDUgBHAEIAAD8A
8D8P2n3eK8Ch8PfN9z9K5Hw7BZ63dWGrQ6ZrUmqNLamK607w+PKsYFjYSzulssYkWS4MyoybZkFvuDhlCn0vw/afd4roNK8PfMvyfpX1PYJaR+HN
Oj0ydLmxjto0ilhKASRhF2MqoAg3cEbFC46DGK7+ytP9HXiu1svD3+jr8n6VmyRvJIxToONoIO325rxXw/afd4q3D4e+b7n6V4h8B9E0h/Dkl1fX
TRXUc8Gn3iILW4gnhmmieGKURqJx5puChBdlzCRLlE8qvS/D9p93iuh0rw98y/J+lfQaRTrp1kbs3fnPFGJDP5fm5IGd/l5TfnJO3K5ziu/srT/R
14rtLLw9/o6/J+lYt9uWbCTMAAcgIp5yc+leD+H/AOGsGH71fPH7On/IF8W/9hrw/wD+l4r0vw//AA10GlfeWvqq7/48Ivr/AOzGu/sv+Pda7Sy/
491rLsv9UfrX/9k=
""",
    "wide tables": """
/9j/4AAQSkZJRgABAQAAAQABAAD/2wCDEAEsAS0BNAE8ATUBLgEvATYBPQFEAUwBRQE+ATcBMAExATgBPwFGAU0BVAFcAVUBTgFHAUABOQEyATMB
OgFBAUgBTwFWAV0BZAFlAV4BVwFQAUkBQgE7AUMBSgFRAVgBXwFmAWcBYAFZAVIBSwFTAVoBYQFoAWkBYgFbAWMBagFr/9sAQwERERERERERERER
ERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERERER/8EAEQgAEQARAwEiAAIRAQMRAf/EAB8AAAEFAQEB
AQEBAAAAAAAAAAABAgMEBQYHCAkKC//EALUQAAIBAwMCBAMFBQQEAAABfQECAwAEEQUSITFBBhNRYQcicRQygZGhCCNCscEVUtHwJDNicoIJChYX
GBkaJSYnKCkqNDU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6g4SFhoeIiYqSk5SVlpeYmZqio6Slpqeoqaqys7S1tre4ubrC
w8TFxsfIycrS09TV1tfY2drh4uPk5ebn6Onq8fLz9PX29/j5+v/EAB8BAAMBAQEBAQEBAQEAAAAAAAABAgMEBQYHCAkKC//EALURAAIBAgQEAwQH
BQQEAAECdwABAgMRBAUhMQYSQVEHYXETIjKBCBRCkaGxwQkjM1LwFWJy0QoWJDThJfEXGBkaJicoKSo1Njc4OTpDREVGR0hJSlNUVVZXWFlaY2Rl
ZmdoaWpzdHV2d3h5eoKDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uLj5OXm5+jp6vLz9PX29/j5
+v/aAAwDAQACEQMRAD8AbS0Utenha1qckpJ2hBSsrNSvJcr92942as2ndtuPvRk8o1dgopaKr6x5/ia+18xKWiiuHBf7p/3En+cThjv8kLRRRVGp
/9k=
""",
}


def digest(data):
    return hashlib.sha256(data).hexdigest()[:16]


def picture(width, height, mode="RGB"):
    if mode == "1":
        image = Image.new("1", (width, height), 1)
        image.paste(0, (width // 3, height // 4, width - 1, height))
        return image
    image = Image.new("RGB", (width, height))
    pixels = image.load()
    state = 7
    for y in range(height):
        for x in range(width):
            state = (state * 1103515245 + 12345) % 2147483648
            noise = state >> 16 & 63
            pixels[x, y] = ((x * 7 + y * 3) % 256, (x * x // 9 + y * 5) % 256, (255 - x * 3 + noise) % 256)
    return image.convert(mode)


def saved(image, **options):
    out = io.BytesIO()
    image.save(out, "JPEG", **options)
    return out.getvalue()


def show(label, data):
    image = Image.open(io.BytesIO(data))
    print(label, image.format, image.mode, image.size, image.info, digest(image.tobytes()))
    return image


for name, text in FILES.items():
    data = base64.b64decode(text)
    image = show(name, data)
    for size in [(20, 20), (9, 9), (4, 4), (2, 2)]:
        small = Image.open(io.BytesIO(data))
        small.thumbnail(size)
        print("  ", size, small.size, digest(small.tobytes()))

for size in [(1, 1), (2, 3), (5, 16), (8, 8), (16, 16), (17, 17), (33, 7), (64, 40), (75, 51)]:
    for mode in ["RGB", "L", "1"]:
        image = picture(*size, mode)
        for options in [{}, {"quality": 95}, {"quality": 30, "optimize": True}, {"subsampling": 0}, {"subsampling": 1}]:
            data = saved(image, **options)
            print(size, mode, options, len(data), digest(data))
            show("  ", data)

large = picture(301, 203)
for quality in [-1, 0, 1, 10, 25, 49, 50, 51, 75, 90, 99, 100, 200]:
    for subsampling in ["4:4:4", "4:2:2", "4:2:0"]:
        data = saved(large, quality=quality, subsampling=subsampling, optimize=quality in [0, 10, 50])
        print(quality, subsampling, len(data), digest(data), digest(Image.open(io.BytesIO(data)).tobytes()))

for size in [(150, 150), (128, 64), (100, 100), (64, 64), (37, 90), (30, 30), (16, 16), (5, 5), (300, 300), (1, 1)]:
    for data in [saved(large), saved(large, subsampling=0), saved(large, subsampling=1), saved(large.convert("L"))]:
        image = Image.open(io.BytesIO(data))
        image.thumbnail(size)
        print(size, image.size, digest(image.tobytes()), end=" ")
        image.thumbnail((3, 3), Image.Resampling.LANCZOS)
        print(image.size, digest(image.tobytes()))

# What is in the file besides the pixels.
noted = saved(
    large, dpi=(72.5, 300), comment=b"made here", exif=b"Exif\0\0MM\0*\0\0\0\x08\0\0\0\0\0\0", icc_profile=bytes(range(256)) * 300
)
image = show("noted", noted)
again = saved(image)
show("again", again)
show("without a comment", saved(image, comment=b""))
show("dots in an inch", saved(large, dpi=(300, 300)))
show("no dots", saved(large, dpi=(0, 300)))
print(digest(saved(image, icc_profile=image.info.get("icc_profile"), dpi=image.info["dpi"])))

with tempfile.TemporaryDirectory() as directory:
    for name in ["a.jpg", "b.JPEG", "c.jpe", "d.jfif"]:
        path = Path(directory, name)
        large.save(path, quality=85)
        print(name, path.stat().st_size, digest(path.read_bytes()))
    with Image.open(Path(directory, "a.jpg")) as image:
        print(image.format, image.filename == str(Path(directory, "a.jpg")))
        image.crop((10, 10, 90, 80)).resize((40, 35)).save(Path(directory, "small.png"))
        image.convert("L").save(Path(directory, "a.jpg"))
    print(digest(Image.open(Path(directory, "small.png")).tobytes()), Image.open(Path(directory, "a.jpg")).mode)

"""Pillow's images: every operation on small images of many sizes, compared by their pixels."""
import hashlib
import io
import tempfile
from pathlib import Path

from PIL import Image, ImageChops


def show(label, image):
    digest = hashlib.sha256(image.tobytes()).hexdigest()[:16] if image.mode != "1" else image.getbbox()
    print(label, image.mode, image.size, image.format, image.info, digest)


def pattern(mode, width, height, seed=1):
    """An image with gradients, noise and flat parts."""
    bands = {"L": 1, "LA": 2, "RGB": 3, "RGBA": 4}[mode]
    parts = []
    state = seed
    for band in range(bands):
        part = Image.new("L", (width, height), 40 * band)
        pixels = part.load()
        for y in range(height):
            for x in range(width):
                state = (state * 1103515245 + 12345) & 0x7FFFFFFF
                if x % 11 < 7:
                    pixels[x, y] = (x * 7 + y * (band + 3) + (state >> 16) % 23) % 256
        parts.append(part)
    return parts[0] if bands == 1 else Image.merge(mode, parts)


MODES = ["L", "LA", "RGB", "RGBA"]
images = {mode: pattern(mode, 61, 37) for mode in MODES}
for mode, image in images.items():
    show("pattern", image)

print("-- modes")
for image in images.values():
    for mode in MODES:
        show("convert", image.convert(mode))
bits = Image.new("1", (9, 5))
bits.putpixel((3, 2), 1)
bits.putpixel((8, 4), 255)
for mode in ["1", *MODES]:
    show("bits", bits.convert(mode))

print("-- sizes")
FILTERS = [Image.NEAREST, Image.BOX, Image.BILINEAR, Image.HAMMING, Image.BICUBIC, Image.Resampling.LANCZOS]
SIZES = [(61, 37), (30, 18), (7, 5), (1, 1), (122, 74), (61, 10), (13, 37), (200, 3), (3, 200), (62, 38)]
for image in images.values():
    show("default", image.resize((20, 20)))
    for number, size in enumerate(SIZES):
        for resample in FILTERS:
            show(f"resize {number} {resample}", image.resize(size, resample))
    show("box", image.resize((10, 10), Image.BILINEAR, (3, 4, 40, 30)))
    show("box", image.resize((37, 26), Image.BILINEAR, box=(3, 4, 40, 30)))
    show("fraction", image.resize((10, 10), Image.LANCZOS, (3.5, 4.25, 40.5, 30.75)))
    for size in [(100, 100), (30, 30), (12, 90), (90, 12), (5, 5), (2, 2), (1, 1), (10.7, 20.2)]:
        small = image.copy()
        print(small.thumbnail(size), end=" ")
        show(f"thumbnail {size}", small)
    small = image.copy()
    small.thumbnail((9, 9), Image.LANCZOS)
    show("thumbnail", small)
wide = pattern("RGB", 700, 9)
for size in [(50, 50), (333, 333), (64, 2), (7, 7)]:
    small = wide.copy()
    small.thumbnail(size)
    show("wide", small)
    show("tall", wide.rotate(90, expand=True).resize(size))

print("-- parts")
for image in images.values():
    for box in [(0, 0, 61, 37), (5, 6, 30, 20), (-4, -3, 10, 10), (50, 30, 80, 50), (70, 70, 75, 75), (4, 4, 4, 9)]:
        show(f"crop {box}", image.crop(box))
    show("rounded", image.crop((0.5, 1.5, 10.5, 20.4)))
    for method in range(7):
        show(f"transpose {method}", image.transpose(method))
    for angle in [0, 180, 360, -180.0]:
        show(f"rotate {angle}", image.rotate(angle))
    for angle in [90, 270, -90, 450]:
        show(f"rotate {angle}", image.rotate(angle, expand=True))
    show("point", image.point(lambda value: value * 1.5 - 20))
    show("table", image.point([255 - value for value in range(256)] * len(image.getbands())))
    print(image.getbands(), image.getextrema(), sum(image.histogram()), image.histogram()[:20])
    print([band.getbbox() for band in image.split()], image.getchannel(0).size, image.getchannel(image.getbands()[-1]).mode)
for box in [(5, 5, 4, 9), (5, 5, 9, 4)]:
    try:
        images["L"].crop(box)
    except ValueError as error:
        print(error)

print("-- pasting")
stamp = pattern("RGBA", 20, 15, 7)
for mode in MODES:
    for source in [stamp, stamp.convert("RGB"), stamp.convert("L"), stamp.convert("LA")]:
        for place in [(0, 0), (-5, -6), (50, 30), (100, 100), (3, 4, 23, 19)]:
            image = images[mode].copy()
            print(image.paste(source, place), end=" ")
            show(f"paste {source.mode} {place}", image)
        for mask in [stamp, stamp.convert("LA"), stamp.getchannel("A"), bits.resize((20, 15))]:
            image = images[mode].copy()
            image.paste(source, (7, -2), mask)
            show(f"mask {source.mode} {mask.mode}", image)
    for colour in ["#fc8", "teal", "#10203040", "RED"]:
        image = images[mode].copy()
        image.paste(colour, (3, 3, 23, 18))
        image.paste(colour, (30, 10), stamp.getchannel("G"))
        image.paste(colour, (30, 20), stamp)
        image.paste(colour, (10, 20), bits)
        show(f"paste {colour}", image)
image = images["RGB"].copy()
image.paste(image, (3, 3))
image.paste((1, 2, 3), (0, 0, 5, 5))
image.paste(9, (5, 0, 10, 5))
image.paste(stamp.convert("RGB"), stamp.resize((20, 15)))
show("itself", image)
for wrong in [lambda: image.paste(stamp, (0, 0, 5, 5)), lambda: image.paste("red", (1, 1))]:
    try:
        wrong()
    except ValueError as error:
        print(type(error).__name__, error)
clear = Image.new("RGBA", (8, 8))
clear.paste("orange", (0, 0, 8, 8), Image.new("L", (8, 8), 100))
print(clear.getpixel((2, 2)))

print("-- pixels")
image = images["RGB"].copy()
pixels = image.load()
print(pixels[0, 0], pixels[-1, -1], image.getpixel((5, 6)), image.getpixel([7, 8]), image.getpixel((1.9, 2.1)))
pixels[2, 3] = (300, -5, 7)
image.putpixel((4, 4), (1, 2, 3))
print(pixels[2, 3], pixels[4, 4], image.getpixel((2, 3)))
for wrong in [(61, 0), (0, 37), (-62, 0)]:
    try:
        image.getpixel(wrong)
    except IndexError as error:
        print(error)
print(images["L"].resize((3, 2)).getcolors(), images["L"].getcolors(3), images["LA"].getpixel((9, 9)))
print(image.resize((3, 2)).get_flattened_data())
sequence = image.resize((4, 3)).getdata()
print(len(sequence), sequence[0], sequence[-1], list(sequence), [sum(pixel) for pixel in sequence])
print(max(images["L"].resize((5, 5)).getdata()))
for text in ["red", "#abc", "#a1b2c3", "white", "LightGoldenRodYellow"]:
    print(text, [Image.new(mode, (1, 1), text).getpixel((0, 0)) for mode in MODES])
print(Image.new("RGB", (2, 2), 0x112233).getpixel((1, 1)), Image.new("L", (1, 1), 300).getpixel((0, 0)))
print(Image.new("RGB", (0, 5)).size, Image.new("RGBA", (2, 1)).tobytes(), Image.new("L", (3, 3)).getbbox())

print("-- comparing")
other = images["RGB"].copy()
print(ImageChops.difference(images["RGB"], other).getbbox(), other == images["RGB"], other != image, other == 3)
other.putpixel((10, 12), (0, 0, 0))
other.putpixel((20, 30), (0, 255, 0))
print(ImageChops.difference(images["RGB"], other).getbbox())
for name in ["difference", "lighter", "darker", "multiply", "screen", "add", "subtract"]:
    combine = getattr(ImageChops, name)
    show(name, combine(images["RGB"], stamp.convert("RGB")))
    show(name, combine(images["RGBA"], stamp))
show("invert", ImageChops.invert(images["LA"]))
print(ImageChops.difference(stamp, stamp.copy()).getbbox(), stamp.getbbox(), stamp.getbbox(alpha_only=False))
try:
    ImageChops.difference(images["L"], stamp)
except ValueError as error:
    print(error)

print("-- files")
with tempfile.TemporaryDirectory() as directory:
    folder = Path(directory)
    big = pattern("RGB", 333, 222, 5)
    flat = Image.new("RGB", (300, 200), "navy")
    for name, image in [*images.items(), ("bits", bits), ("big", big), ("flat", flat), ("stamp", stamp)]:
        for options in [{}, {"optimize": True}, {"compress_level": 1}, {"compress_level": 0}, {"dpi": (300, 72.5)}]:
            path = folder / f"{name}.png"
            print(image.save(path, **options), end=" ")
            print(name, options, hashlib.sha256(path.read_bytes()).hexdigest()[:16], path.stat().st_size)
            again = Image.open(path)
            print(again.size, again.mode, again.format, again.info, Path(again.filename).name, again.width, again.height)
            show("again", again)
            print(again.convert(image.mode).tobytes() == image.tobytes() if image.mode != "1" else again.getbbox())
    with Image.open(str(folder / "big.png")) as image:
        image.load()
        image.thumbnail((100, 100))
        image.save(folder / "small.PNG", "PNG")
    print(hashlib.sha256((folder / "small.PNG").read_bytes()).hexdigest())
    print(image.size, image.getpixel((3, 3)))
    data = io.BytesIO()
    big.save(data, format="png")
    print(len(data.getvalue()), hashlib.sha256(data.getvalue()).hexdigest())
    show("memory", Image.open(io.BytesIO(data.getvalue())))
    data.seek(0)
    print(Image.open(data).size)
    big.convert("RGB").crop((0, 0, 40, 30)).resize((20, 15)).save(str(folder / "chain.png"))
    print(Image.open(folder / "chain.png").convert("L").getpixel((4, 4)))
    try:
        Image.open(folder / "missing.png")
    except FileNotFoundError as error:
        print(error.errno, error.strerror)
import PIL
print(PIL.__version__, Image.__version__)

"""ImageOps, ImageStat, ImageEnhance, ImageFilter and the ways to mix two images."""
import hashlib
import random

from PIL import Image, ImageDraw, ImageEnhance, ImageFilter, ImageOps, ImageStat

R = random.randint


def pattern(mode, width, height):
    image = Image.new(mode, (width, height), 0)
    draw = ImageDraw.Draw(image)
    for _ in range(12):
        colour = tuple(R(0, 255) for _ in mode)
        x, y = R(-20, 80), R(-20, 80)
        draw.ellipse((x, y, x + R(0, 60), y + R(0, 60)), fill=colour)
    return image


def show(name, make):
    try:
        image = make()
        print(name, image.mode, image.size, hashlib.md5(image.tobytes()).hexdigest())
    except (ValueError, TypeError, OSError) as error:
        print(name, type(error).__name__, error)


def operations(image, size):
    yield "contain", lambda: ImageOps.contain(image, size)
    yield "cover", lambda: ImageOps.cover(image, size)
    yield "fit", lambda: ImageOps.fit(image, size)
    yield "fit part", lambda: ImageOps.fit(image, size, Image.LANCZOS, 0.05, (0.2, 0.8))
    yield "pad", lambda: ImageOps.pad(image, size, color=random.choice([None, "red", 3]))
    yield "grayscale", lambda: ImageOps.grayscale(image)
    yield "invert", lambda: ImageOps.invert(image)
    yield "mirror", lambda: ImageOps.mirror(image)
    yield "flip", lambda: ImageOps.flip(image)
    yield "autocontrast", lambda: ImageOps.autocontrast(image, cutoff=R(0, 10))
    yield "equalize", lambda: ImageOps.equalize(image)
    yield "posterize", lambda: ImageOps.posterize(image, R(1, 8))
    yield "solarize", lambda: ImageOps.solarize(image, R(1, 200))
    yield "expand", lambda: ImageOps.expand(image, border=(1, 2, 3, 4), fill=0)
    yield "crop", lambda: ImageOps.crop(image, 1)
    yield "scale", lambda: ImageOps.scale(image, 1.5)
    yield "colorize", lambda: ImageOps.colorize(image.convert("L"), "black", (255, 10, 9), mid="blue")


def mixtures(image, other):
    yield "blend", lambda: Image.blend(image, other, random.choice([0.0, 0.3, 1.0, 1.4, -0.2]))
    yield "alpha_composite", lambda: Image.alpha_composite(image, other)
    yield "composite", lambda: Image.composite(image, other, other.convert("L"))
    yield "frombytes", lambda: Image.frombytes(image.mode, image.size, image.tobytes())
    yield "too short", lambda: Image.frombytes("RGB", (4, 4), b"123")

    def covered():
        copy = image.copy()
        copy.alpha_composite(pattern(image.mode, R(1, 50), R(1, 50)), (R(-9, 40), R(-9, 40)))
        return copy

    def with_alpha(alpha):
        copy = image.copy()
        copy.putalpha(alpha)
        return copy

    yield "covered", covered
    yield "putalpha", lambda: with_alpha(R(0, 255))
    yield "putalpha image", lambda: with_alpha(other.convert("L"))


def filters():
    for name in "BLUR CONTOUR DETAIL EDGE_ENHANCE EDGE_ENHANCE_MORE EMBOSS FIND_EDGES SHARPEN SMOOTH SMOOTH_MORE".split():
        yield name, getattr(ImageFilter, name)
    for radius in (0, 1, 2, 17, 3.7, (2, 0.4), (0, 3), 45):
        yield f"gaussian {radius}", ImageFilter.GaussianBlur(radius)
        yield f"box {radius}", ImageFilter.BoxBlur(radius)
    yield "unsharp", ImageFilter.UnsharpMask()
    yield "unsharp more", ImageFilter.UnsharpMask(random.random() * 5, R(0, 400), R(0, 9))
    for size in (1, 3, 7):
        yield f"min {size}", ImageFilter.MinFilter(size)
        yield f"max {size}", ImageFilter.MaxFilter(size)
        yield f"median {size}", ImageFilter.MedianFilter(size)
        yield f"mode {size}", ImageFilter.ModeFilter(size)
        yield f"rank {size}", ImageFilter.RankFilter(size, size * size // 3)
    yield "kernel 3", ImageFilter.Kernel((3, 3), [random.uniform(-3, 3) for _ in range(9)], offset=R(-20, 20))
    yield "kernel 5", ImageFilter.Kernel((5, 5), [R(-3, 9) for _ in range(25)], 7)
    yield "kernel 4", ImageFilter.Kernel((4, 4), [1] * 16)


class Halved(ImageFilter.MultibandFilter):
    def filter(self, image):
        return ImageFilter.BoxBlur(0.5).filter(image)


random.seed(4)
for mode in ["RGB", "L", "RGBA", "LA"]:
    for size in [(61, 37), (3, 5), (1, 1)]:
        image = pattern(mode, *size)
        for name, make in [*operations(image, (R(1, 70), R(1, 70))), *mixtures(image, pattern(mode, *size))]:
            show(name, make)
        for name, one in [*filters(), ("own", Halved)]:
            show(name, lambda: image.filter(one))
        for name in ["Brightness", "Contrast", "Color", "Sharpness"]:
            for factor in (0, 0.5, 1, 1.7):
                show(name, lambda: getattr(ImageEnhance, name)(image).enhance(factor))
        statistics = ImageStat.Stat(image)
        for name in ["count", "sum", "sum2", "mean", "median", "rms", "var", "stddev", "extrema"]:
            print(name, getattr(statistics, name))
        mask = image.convert("L").point(lambda value: 255 if value > 90 else 0)
        print("masked", image.histogram(mask)[:300:7], isinstance(mask, Image.Image))

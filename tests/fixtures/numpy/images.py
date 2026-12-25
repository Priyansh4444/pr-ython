"""Arrays of images, and images of arrays."""

import numpy as np
from PIL import Image, ImageDraw

picture = Image.new("RGB", (6, 4), (10, 200, 30))
picture.putpixel((1, 2), (255, 0, 7))
for mode in ("RGB", "RGBA", "L", "LA"):
    pixels = np.array(picture.convert(mode))
    print(mode, pixels.dtype, pixels.shape, pixels.tolist())
    back = Image.fromarray(pixels)
    print(back.mode, back.size, back.tobytes())
pixels = np.asarray(picture).astype(float)
print(pixels.mean(axis=(0, 1)), pixels[..., 0].max(), np.argwhere(pixels[..., 0] == 255))
grey = (np.arange(12).reshape(3, 4) * 9).astype(np.uint8)
print(Image.fromarray(grey, "L").tobytes(), Image.fromarray(grey[::-1, ::2]).tobytes())
difference = np.abs(pixels - np.asarray(picture.rotate(180)).astype(float)).max(axis=2)
print((difference > 0).sum(), difference.tolist())


def fill(image, ink):
    ImageDraw.floodfill(image, (0, 0), ink)
    return image.tobytes()[:8]


# An image of grey or RGBA numbers shows the memory of the array until something changes the image.
for shape in ((3, 4), (3, 4, 2), (3, 4, 3), (3, 4, 4)):
    samples = np.zeros(shape, np.uint8)
    ink = (9,) * shape[2] if len(shape) > 2 else 9
    image = Image.fromarray(samples)
    access, data = image.load(), image.getdata()
    try:
        access[0, 0] = ink
    except ValueError as problem:
        print(problem)
    print(image.mode, fill(image, ink))
    samples[1, 1] = 99
    print(image.getpixel((1, 1)), access[1, 1], data[5], np.asarray(image)[1, 1])
    copy = image.copy()
    image.putpixel((2, 2), ink)
    samples[1, 1] = 3
    print(image.getpixel((1, 1)), access[1, 1], copy.getpixel((1, 1)), fill(image, ink), fill(copy, ink), samples.sum())
    for change in ("paste", "draw", "putalpha", "thumbnail"):
        image = Image.fromarray(samples)
        if change == "paste":
            image.paste(ink, (0, 0, 1, 1))
        elif change == "draw":
            ImageDraw.Draw(image).point((0, 0), ink)
        elif change == "putalpha":
            image.putalpha(7)
        else:
            image.thumbnail((2, 2))
        samples[0] = 5
        print(change, image.mode, image.tobytes()[:8], samples[0, 0])
        samples[0] = 0
    print(Image.fromarray(samples[:, ::-1]).load()[0, 0], fill(Image.fromarray(samples[:, ::-1]), ink), fill(Image.fromarray(samples[1:]), ink))

"""ImageDraw, ImageFont and ImageText: shapes and text at random places, compared by their pixels."""
import hashlib
import random

from PIL import Image, ImageDraw, ImageFont

R, F = random.randint, random.uniform
WORDS = ["Hello", "AV To fi", "a", "", "office", "x^2 (y)", "12:30", "multi\nline text\n\nend", "Quick, brown!"]


def maybe(value):
    return random.choice([None, value])


class Canvas:
    def __init__(self, mode, draw_mode=None):
        self.mode = draw_mode or mode
        self.size = R(20, 160), R(20, 120)
        self.image = Image.new(mode, self.size)
        self.draw = ImageDraw.Draw(self.image, draw_mode)
        self.fonts = [ImageFont.load_default(R(6, 40)), ImageFont.load_default(F(5, 30)), None]

    def colour(self):
        if random.random() < 0.3 and self.mode != "1":
            return random.choice(["red", "#0f0", "white", "#12345678", "black", "rgb(1, 2, 3)"])
        bands = 1 if self.mode == "1" else len(self.mode)
        return R(0, 255) if bands == 1 else tuple(R(0, 255) for _ in range(bands))

    def point(self):
        pick = random.choice([R, F])
        return tuple(pick(-20, side + 20) for side in self.size)

    def points(self, low, high):
        return [self.point() for _ in range(R(low, high))]

    def box(self):
        (a, b), (c, d) = self.point(), self.point()
        return min(a, c), min(b, d), max(a, c), max(b, d)

    def style(self, widest):
        return {"fill": maybe(self.colour()), "outline": maybe(self.colour()), "width": R(0, widest)}

    def shape(self, kind):
        draw = self.draw
        match kind:
            case 0:
                draw.line(self.points(2, 6), fill=self.colour(), width=R(1, 12), joint=maybe("curve"))
            case 1:
                draw.rectangle(self.box(), **self.style(6))
            case 2:
                draw.ellipse(self.box(), **self.style(9))
            case 3:
                draw.arc(self.box(), F(-400, 800), F(-400, 800), fill=self.colour(), width=R(1, 9))
            case 4:
                draw.chord(self.box(), R(-90, 360), R(-90, 460), **self.style(9))
            case 5:
                draw.pieslice(self.box(), R(-90, 360), F(-90, 460), **self.style(9))
            case 6:
                draw.polygon(self.points(2, 8), **self.style(6))
            case 7:
                draw.point(self.points(1, 8), fill=self.colour())
            case 8:
                corners = maybe(tuple(random.random() < 0.5 for _ in range(4)))
                draw.rounded_rectangle(self.box(), F(0, 30), corners=corners, **self.style(6))
            case 9:
                draw.regular_polygon((self.point(), R(1, 40)), R(3, 9), F(0, 90), fill=self.colour())
            case 10:
                draw.circle(self.point(), R(0, 40), **self.style(5))

    def text(self):
        text = random.choice(WORDS)
        style = {"font": random.choice(self.fonts)}
        if random.random() < 0.3:
            style["stroke_width"] = random.choice([1, 2, 1.5])
        if random.random() < 0.4:
            style["anchor"] = random.choice("lmr") + random.choice("ams" if "\n" in text else "atmsbd")
        if random.random() < 0.3:
            style["align"] = random.choice(["left", "center", "right", "justify"])
        place = self.point()
        self.draw.text(place, text, fill=self.colour(), **style)
        print(self.draw.textbbox(place, text, **style))
        if "\n" not in text:
            print(self.draw.textlength(text, font=style["font"]))


for seed, modes in enumerate([("RGB",), ("RGBA",), ("L",), ("1",), ("LA",), ("RGB", "RGBA")] * 4):
    random.seed(seed)
    canvas = Canvas(*modes)
    for step in range(24):
        kind = R(0, 14)
        try:
            canvas.shape(kind) if kind < 11 else canvas.text()
        except (ValueError, TypeError) as error:
            print(type(error).__name__, error)
        print(seed, step, hashlib.md5(canvas.image.tobytes()).hexdigest())

print(ImageFont.load_default().getbbox("sizes"), ImageFont.load_default(24).getname())
for wrong in (lambda draw: draw.line([1, 2, 3]), lambda draw: draw.rectangle((9, 9, 1, 1)), lambda draw: draw.text((0, 0), "a", anchor="xx")):
    try:
        wrong(ImageDraw.Draw(Image.new("RGB", (9, 9))))
    except (ValueError, TypeError) as error:
        print(type(error).__name__, error)

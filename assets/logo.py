"""Draws assets/pry-thon.svg: a deadpan python in white ink on black.

    python3 assets/logo.py > assets/pry-thon.svg

Every line is a filled brush stroke that tapers at its ends, with a little seeded wobble, so it
reads as hand-inked rather than as a vector stroke.
"""
import math
import random

rng = random.Random(7)
SIZE = 460
INK = "#fff"


def wobble(points, amount=1.2):
    length = sum(math.dist(a, b) for a, b in zip(points, points[1:]))
    amount = min(amount, length / 70)  # short marks stay steady
    phase = [rng.uniform(0, 6.3) for _ in range(4)]
    out = []
    for i, (x, y) in enumerate(points):
        t = i / max(1, len(points) - 1)
        out.append((x + amount * math.sin(9 * t + phase[0]) + 0.5 * amount * math.sin(23 * t + phase[1]),
                    y + amount * math.sin(11 * t + phase[2]) + 0.5 * amount * math.sin(29 * t + phase[3])))
    return out


def polyline(controls, steps=6, bend=0.0):
    """Segments with sharp corners, each bowed sideways by `bend` of its length so spikes sweep."""
    out = []
    for a, b in zip(controls, controls[1:]):
        mx, my = (a[0] + b[0]) / 2, (a[1] + b[1]) / 2
        dx, dy = b[0] - a[0], b[1] - a[1]
        c = (mx - dy * bend, my + dx * bend)
        for i in range(steps):
            t = i / steps
            out.append(tuple((1 - t) ** 2 * a[k] + 2 * (1 - t) * t * c[k] + t * t * b[k] for k in (0, 1)))
    return [*out, controls[-1]]


def spline(controls, steps=14, closed=False):
    """Catmull-Rom through `controls`."""
    pts = list(controls)
    if closed:
        pts = [pts[-1], *pts, pts[0], pts[1]]
    else:
        pts = [pts[0], *pts, pts[-1]]
    out = []
    for i in range(1, len(pts) - 2):
        p0, p1, p2, p3 = pts[i - 1], pts[i], pts[i + 1], pts[i + 2]
        for s in range(steps):
            t = s / steps
            out.append(tuple(0.5 * (2 * p1[k] + (-p0[k] + p2[k]) * t + (2 * p0[k] - 5 * p1[k] + 4 * p2[k] - p3[k]) * t * t
                                    + (-p0[k] + 3 * p1[k] - 3 * p2[k] + p3[k]) * t ** 3) for k in (0, 1)))
    out.append(pts[-2] if not closed else out[0])
    return out


def normals(points):
    out = []
    for i in range(len(points)):
        a = points[max(0, i - 1)]
        b = points[min(len(points) - 1, i + 1)]
        dx, dy = b[0] - a[0], b[1] - a[1]
        n = math.hypot(dx, dy) or 1
        out.append((-dy / n, dx / n))
    return out


def brush(points, width=4.2, taper=0.35, closed=False):
    """A filled outline around `points`, thinning toward open ends like a pen lifting."""
    points = wobble(points)
    ns = normals(points)
    left, right = [], []
    for i, ((x, y), (nx, ny)) in enumerate(zip(points, ns)):
        t = i / max(1, len(points) - 1)
        w = width * (0.82 + 0.18 * math.sin(7 * t + 1.3))
        if not closed:
            w *= max(0.18, math.sin(math.pi * t) ** taper)
        left.append((x + nx * w / 2, y + ny * w / 2))
        right.append((x - nx * w / 2, y - ny * w / 2))
    ring = left + right[::-1]
    return "M" + " L".join(f"{x:.1f} {y:.1f}" for x, y in ring) + "Z"


def offset(points, half_width):
    ns = normals(points)
    side = []
    for i, ((x, y), (nx, ny)) in enumerate(zip(points, ns)):
        w = half_width(i / (len(points) - 1))
        side.append(((x + nx * w, y + ny * w), (x - nx * w, y - ny * w)))
    return [a for a, _ in side], [b for _, b in side]


HEAD = (214, 176, 66, 58)  # cx, cy, rx, ry: the jaw the neck tucks into


def inside_head(p, pad=0.0):
    cx, cy, rx, ry = HEAD
    return ((p[0] - cx) / (rx + pad)) ** 2 + ((p[1] - cy) / (ry + pad)) ** 2 < 1


def at(points):
    cx, cy, _, _ = HEAD
    return [(cx + x, cy + y) for x, y in points]


def head():
    """The jaw below the hair, cheek to cheek."""
    jaw = at([(-64, -2), (-60, 26), (-36, 52), (0, 60), (36, 50), (58, 26), (63, -6)])
    return [brush(spline(jaw, 10), 4.6, 0.15)]


def swirl(points, degrees):
    """Turns every spike tip (odd points) around the head centre, so the mop sweeps one way."""
    cx, cy, _, _ = HEAD
    out = []
    for i, (x, y) in enumerate(points):
        if i % 2:
            a = math.radians(degrees)
            dx, dy = x - cx, y - cy
            x, y = cx + dx * math.cos(a) - dy * math.sin(a), cy + dx * math.sin(a) + dy * math.cos(a)
        out.append((x, y))
    return out


def hair():
    """The shaggy mop from the avatar: long swept spikes outside, a ragged fringe over the forehead."""
    outer = at([(-64, -2), (-92, 18), (-74, -14), (-108, -24), (-78, -44), (-100, -80), (-60, -68), (-66, -114),
                (-30, -84), (-4, -126), (12, -88), (50, -116), (40, -78), (90, -94), (66, -56), (108, -52),
                (74, -30), (102, -4), (63, -6)])
    fringe = at([(63, -6), (54, -34), (44, -8), (26, -42), (18, -14), (0, -46), (-10, -12), (-30, -40),
                 (-36, -8), (-56, -32), (-58, 0), (-64, -2)])
    strokes = [brush(polyline(swirl(outer, 14), 8, 0.16), 4.2, 0.15), brush(polyline(fringe, 6, -0.06), 3.8, 0.2)]
    # One loose strand, the way a quick sketch leaves it.
    strokes.append(brush(spline(at([(-16, -118), (-2, -134), (22, -138)]), 6), 3.0, 0.5))
    return strokes


def body():
    spine = spline([(232, 214), (254, 258), (246, 302), (196, 326), (146, 356), (150, 404),
                    (222, 428), (306, 416), (366, 386), (400, 348), (404, 310)], steps=16)
    half = lambda t: 27 if t < 0.12 else 27 * (1 - t) ** 0.85 + 0.8
    a, b = offset(spine, half)
    a = [p for p in a if not inside_head(p, 1)]
    b = [p for p in b if not inside_head(p, 1)]
    # One stroke down one side, round the tail tip and back up the other.
    return [brush(a + b[::-1], 4.4, 0.12)]


def face():
    cx, cy, _, _ = HEAD
    eyes = [f'<ellipse cx="{cx - 22}" cy="{cy + 14}" rx="6.5" ry="12.5" transform="rotate(-4 {cx - 22} {cy + 14})"/>',
            f'<ellipse cx="{cx + 21}" cy="{cy + 12}" rx="6.5" ry="12.5" transform="rotate(5 {cx + 21} {cy + 12})"/>']
    mouth = brush(polyline(at([(-14, 38), (16, 36)]), 8), 3.6, 0.3)
    return eyes, [mouth]


def main():
    paths = [*head(), *body(), *hair()]
    eyes, lines = face()
    paths += lines
    dots = [(326, 214, 4.6), (344, 212, 4.6), (362, 210, 4.6), (410, 70, 2.2)]
    print(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {SIZE} {SIZE}" width="{SIZE}" height="{SIZE}" role="img" aria-label="pry-thon">')
    print(f'<rect width="{SIZE}" height="{SIZE}" fill="#000"/>')
    print(f'<g fill="{INK}">')
    for d in paths:
        print(f'<path d="{d}"/>')
    for e in eyes:
        print(e)
    for x, y, r in dots:
        print(f'<circle cx="{x}" cy="{y}" r="{r}"/>')
    print("</g></svg>")


main()

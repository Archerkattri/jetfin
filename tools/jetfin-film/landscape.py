"""An original arctic radio station. Every layer is drawn procedurally."""

import math
import random
from functools import lru_cache
from itertools import pairwise
from pathlib import Path

import numpy as np
import skia as s

W, H = 1920, 1080
ROOT = Path(__file__).resolve().parents[2]
WORK = ROOT / ".local/jetfin-film"
linear = s.SamplingOptions(s.FilterMode.kLinear)


def paint(color):
    return s.Paint(Color=color, AntiAlias=True)


# Paint construction crosses the Python binding for every property.
# Keep particle paints immutable and share them across the shot.
particle_paint = lru_cache(256)(paint)


def polygon(c, points, color):
    p = s.Path()
    p.addPoly(points, True)
    c.drawPath(p, paint(color))


@lru_cache(None)
def sky():
    rng = np.random.default_rng(43)
    y, x = np.ogrid[:H, :W]
    x = x / W
    y = y / H
    light = np.exp(-((x - 0.68) ** 2 * 5 + (y - 0.60) ** 2 * 12))
    a = 0
    for amp, phase, offset in [(0.85, 0, 0.36), (0.36, 1, 0.42), (0.22, 3, 0.20)]:
        d = (
            y
            - offset
            - 0.079 * np.sin(8 * x + phase)
            - 0.027 * np.sin(17 * x + phase)
            + 0.16 * x
        )
        a += (
            amp
            * np.exp(-abs(d) * np.where(d > 0, 47, 8))
            * (
                0.83
                + 0.09 * np.sin(x * 248 + np.sin(37 * x) * 8)
                + 0.045 * np.sin(638 * x)
            )
        )
    bg = np.dstack(
        [
            4 + light * 79 + a * 39,
            11 + light * 111 + a * 184,
            30 + light * 117 + a * 132,
        ]
    )
    bg += rng.normal(0, 1.55, (H, W, 1))
    return s.Image.fromarray(
        np.dstack([np.clip(bg, 0, 255).astype("uint8"), np.full((H, W), 255, "uint8")]),
        colorType=s.ColorType.kRGBA_8888_ColorType,
    )


@lru_cache(None)
def peaks(layer):
    r = random.Random(25 + layer)
    surface = s.Surface(W + 220, H)
    c = surface.getCanvas()
    c.clear(0)
    base = [0xFF25435D, 0xFF162E46, 0xFF0B1E30, 0xFF061222][layer]
    light = [0xFF97CBCE, 0xFF5B95AB, 0xFF36637C, 0xFF163751][layer]
    anchors = [
        (x, 510 + layer * 109 + r.uniform(-150, 95) + 70 * math.sin(x * 0.007 + layer))
        for x in range(-100, W + 500, 145)
    ]

    def ridge(a, b):
        x, y = a
        u, v = b
        if u - x < 4:
            return [a]
        m = ((x + u) / 2, (y + v) / 2 + r.uniform(-0.14, 0.14) * (u - x))
        return ridge(a, m) + ridge(m, b)

    for a, b in pairwise(anchors):
        points = ridge(a, b) + [b]
        polygon(c, points + [(b[0], H), (a[0], H)], base)
        for j, p in enumerate(points[:-1]):
            x, y = p
            v = r.uniform(10, 115) if b[1] > a[1] else r.uniform(3, 30)
            polygon(c, [p, points[j + 1], (x - v * 0.43, y + v)], light)
    return surface.makeImageSnapshot()


def scene(c, t=0):
    c.drawImage(sky(), 0, 0)
    r = random.Random(90)
    for _ in range(390):
        x = r.random() * W
        y = r.random() * 510
        c.drawCircle(
            x,
            y,
            r.uniform(0.4, 1.65),
            particle_paint((int(134 + 80 * math.sin(t + x)) << 24) | 0xD9FAFA),
        )
    for i in range(4):
        c.drawImage(peaks(i), -80 - t * (i + 1) * 2.6, 0, linear)
    c.save()
    c.translate(1400 - t * 14, 635)
    polygon(
        c,
        [
            (-700, 545),
            (-490, 186),
            (-100, 6),
            (110, -9),
            (250, 36),
            (600, 400),
            (850, 540),
        ],
        0xFF071322,
    )
    polygon(
        c,
        [(-490, 186), (-100, 6), (110, -9), (250, 36), (100, 14), (-145, 59)],
        0xFF7BB4C7,
    )
    p = paint(0xFF08101C)
    c.drawRect(s.Rect.MakeXYWH(-64, -68, 146, 66), p)
    polygon(c, [(-82, -66), (-24, -94), (88, -80), (94, -66)], 0xFF102A36)
    for x in range(-54, 58, 19):
        c.drawRect(s.Rect.MakeXYWH(x, -52, 13, 21), paint(0xFFFFC573))
    for j in range(16):
        y = -68 - j * 14
        b = 20 - j
        for side in [-1, 1]:
            c.drawLine(48 + side * b, y, 48 + side * (b - 1), y - 14, p)
            c.drawLine(48 + side * b, y, 48 - side * (b - 1), y - 14, p)
    c.drawLine(48, -292, 48, -350, p)
    for x in [-200, 230]:
        c.drawLine(48, -292, x, 14, p)
    for radius in [78, 29, 12, 5]:
        c.drawCircle(
            48,
            -350,
            radius,
            paint(
                (int((0.5 + 0.5 * math.cos(3 * t)) ** 4 * 1000 / radius + 6) << 24)
                | 0xFF331D
            ),
        )
    c.drawCircle(48, -350, 4, paint(0xFFFFC494))
    c.restore()
    for j in range(240):
        speed = r.uniform(0.25, 1)
        x = (r.random() * W - 180 * t * speed) % W
        y = (r.random() * H + 98 * t * speed) % H
        c.drawCircle(x, y, 1.9 * speed, particle_paint(0x77CEEEFF))


if __name__ == "__main__":
    surface = s.Surface(W, H)
    scene(surface.getCanvas())
    surface.makeImageSnapshot().save(str(WORK / "wide.png"), s.kPNG)

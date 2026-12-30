"""Render the Jetfin mark and channel artwork from the cubic outlines in ../linux/icons/kattri.svg."""
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFont, ImageOps

OUTPUT = Path(__file__).with_name("images")
OBSIDIAN = "#0A0A0C"
SURFACE = "#121218"
CRIMSON = "#C41218"
CORAL = "#FF5A42"
TEXT = "#F4F0F2"
OUTER = [(156, 22), (192, 22, 224, 88, 222, 154), (220, 206, 182, 230, 118, 230),
         (56, 230, 28, 202, 34, 156), (42, 98, 108, 22, 156, 22)]
INNER = [(148, 76), (122, 76, 82, 124, 78, 158), (75, 182, 92, 194, 124, 194),
         (162, 194, 180, 180, 182, 150), (184, 114, 168, 76, 148, 76)]
CORE = [(144, 114), (132, 114, 114, 138, 112, 154), (110, 166, 118, 172, 134, 172),
        (150, 172, 158, 164, 158, 150), (158, 134, 152, 114, 144, 114)]


def outline(path, size):
    points = []
    x, y = path[0]
    for x1, y1, x2, y2, x3, y3 in path[1:]:
        for step in range(41):
            t = step / 40
            u = 1 - t
            bx = u**3 * x + 3 * u**2 * t * x1 + 3 * u * t**2 * x2 + t**3 * x3
            by = u**3 * y + 3 * u**2 * t * y1 + 3 * u * t**2 * y2 + t**3 * y3
            points.append(((bx - 25) * size / 215, (by - 16) * size / 215))
        x, y = x3, y3
    return points


def mark(image, center, size):
    side = size * 3
    mask = Image.new("L", (side, side))
    draw = ImageDraw.Draw(mask)
    for path, tint in [(OUTER, 255), (INNER, 0), (CORE, 255)]:
        draw.polygon(outline(path, side), fill=tint)
    ramp = Image.linear_gradient("L").rotate(32)
    gradient = ImageOps.colorize(ramp, CRIMSON, CORAL).resize((side, side))
    gradient = gradient.resize((size, size), Image.Resampling.LANCZOS)
    mask = mask.resize((size, size), Image.Resampling.LANCZOS)
    image.paste(gradient, (center[0] - size // 2, center[1] - size // 2), mask)


def vertical_gradient(width, height, top, bottom):
    image = Image.new("RGB", (width, height), top)
    draw = ImageDraw.Draw(image)
    for y in range(height):
        t = y / max(1, height - 1)
        color = tuple(round(top[i] * (1 - t) + bottom[i] * t) for i in range(3))
        draw.line([(0, y), (width, y)], fill=color)
    return image


def accent_glow(width, height, cx, cy, rx, ry, tint):
    glow = Image.new("RGB", (width, height), (0, 0, 0))
    draw = ImageDraw.Draw(glow)
    steps = 26
    for step in range(steps, 0, -1):
        ratio = step / steps
        color = tuple(round(channel * (1 - ratio) ** 2) for channel in tint)
        draw.ellipse((cx - rx * ratio, cy - ry * ratio, cx + rx * ratio, cy + ry * ratio), fill=color)
    return glow


def brand_art(name, width, height, *, wordmark=False):
    image = Image.new("RGB", (width, height), OBSIDIAN)
    draw = ImageDraw.Draw(image)
    center_y = int(height * (0.43 if wordmark else 0.50))
    mark_size = min(width, height) * (0.24 if wordmark else 0.48)
    mark(image, (width // 2, center_y), int(mark_size))
    if wordmark:
        font = ImageFont.load_default(size=round(height * 0.100))
        draw.text((width // 2, int(height * 0.65)), "Jetfin", font=font, fill=TEXT, anchor="mm",
                  stroke_width=max(1, height // 540))
    image.save(OUTPUT / name, optimize=True)


def brand_mark(name, size):
    image = Image.new("RGB", (size, size), OBSIDIAN)
    mark(image, (size // 2, size // 2), int(size * 0.60))
    image.save(OUTPUT / name, optimize=True)


def hero_placeholder(name, width, height):
    # Clean moody gradient matching Jetfin desktop/Android TV (no stretched logo watermark).
    image = Image.new("RGB", (width, height), (14, 14, 20))
    pixels = []
    for y in range(height):
        ty = y / max(1, height - 1)
        for x in range(width):
            tx = x / max(1, width - 1)
            r = round(18 + 20 * tx * (1 - ty * 0.45) - 6 * ty)
            g = round(16 + 14 * tx * (1 - ty * 0.55) - 4 * ty)
            b = round(28 + 38 * tx * (1 - ty * 0.45) - 10 * ty)
            pixels.append((max(10, min(255, r)), max(10, min(255, g)), max(12, min(255, b))))
    image.putdata(pixels)
    glow = accent_glow(width, height, int(width * 0.72), int(height * 0.36), int(width * 0.52), int(height * 0.78),
                       (46, 28, 72))
    image = ImageChops.add(image, glow)
    image.save(OUTPUT / name, optimize=True)


def placeholder_art(name, width, height):
    # Clean dark card gradient without a giant stretched logo.
    image = vertical_gradient(width, height, (28, 28, 38), (15, 15, 22))
    glow = accent_glow(width, height, width // 2, int(height * 0.35), int(width * 0.65), int(height * 0.45),
                       (28, 24, 42))
    image = ImageChops.add(image, glow)
    draw = ImageDraw.Draw(image)
    draw.rectangle((0, 0, width - 1, height - 1), outline="#262632", width=2)
    image.save(OUTPUT / name, optimize=True)


def pill_caps(prefix, fill_rgba, size=64):
    """Generate crisp 4x-supersampled semicircle left/right caps for undistorted rounded pills."""
    scale = 4
    h = size * scale
    w = (size // 2) * scale
    full = Image.new("RGBA", (h, h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(full)
    draw.ellipse((0, 0, h - 1, h - 1), fill=fill_rgba)
    left = full.crop((0, 0, w, h)).resize((size // 2, size), Image.Resampling.LANCZOS)
    right = full.crop((w, 0, h, h)).resize((size // 2, size), Image.Resampling.LANCZOS)
    left.save(OUTPUT / f"{prefix}-l.png", optimize=True)
    right.save(OUTPUT / f"{prefix}-r.png", optimize=True)


def pill_ring_caps(prefix, stroke_rgba, stroke_px=3, size=64):
    """Generate crisp 4x-supersampled semicircle outline caps for rounded focus rings."""
    scale = 4
    h = size * scale
    w = (size // 2) * scale
    full = Image.new("RGBA", (h, h), (0, 0, 0, 0))
    draw = ImageDraw.Draw(full)
    draw.ellipse((0, 0, h - 1, h - 1), outline=stroke_rgba, width=stroke_px * scale)
    left = full.crop((0, 0, w, h)).resize((size // 2, size), Image.Resampling.LANCZOS)
    right = full.crop((w, 0, h, h)).resize((size // 2, size), Image.Resampling.LANCZOS)
    left.save(OUTPUT / f"{prefix}-l.png", optimize=True)
    right.save(OUTPUT / f"{prefix}-r.png", optimize=True)


def rounded_ring_png(name, width, height, radius, stroke_rgba, stroke_px=3):
    scale = 3
    img = Image.new("RGBA", (width * scale, height * scale), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    pad = stroke_px * scale // 2
    draw.rounded_rectangle(
        (pad, pad, width * scale - pad - 1, height * scale - pad - 1),
        radius=radius * scale,
        outline=stroke_rgba,
        width=stroke_px * scale,
    )
    img.resize((width, height), Image.Resampling.LANCZOS).save(OUTPUT / name, optimize=True)


def dot_png(name, width, height, fill_rgba):
    scale = 4
    img = Image.new("RGBA", (width * scale, height * scale), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle((0, 0, width * scale - 1, height * scale - 1),
                           radius=(height * scale) // 2, fill=fill_rgba)
    img.resize((width, height), Image.Resampling.LANCZOS).save(OUTPUT / name, optimize=True)


def circle_png(name, size, fill_rgba, ring_rgba=None, ring_px=0):
    scale = 4
    s = size * scale
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    draw.ellipse((0, 0, s - 1, s - 1), fill=fill_rgba,
                 outline=ring_rgba, width=ring_px * scale if ring_rgba else 0)
    img.resize((size, size), Image.Resampling.LANCZOS).save(OUTPUT / name, optimize=True)


def search_icon_png(name, size=32, stroke_rgba=(184, 180, 194, 255)):
    scale = 4
    s = size * scale
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)
    w = max(2, round(2.4 * scale))
    r = round(s * 0.28)
    cx, cy = round(s * 0.42), round(s * 0.42)
    draw.ellipse((cx - r, cy - r, cx + r, cy + r), outline=stroke_rgba, width=w)
    draw.line((cx + round(r * 0.72), cy + round(r * 0.72), round(s * 0.84), round(s * 0.84)),
              fill=stroke_rgba, width=w)
    img.resize((size, size), Image.Resampling.LANCZOS).save(OUTPUT / name, optimize=True)


def backdrop_shade(name, width, height):
    image = Image.new("RGBA", (width, height))
    pixels = []
    for y in range(height):
        bottom = max(0, (y / (height - 1) - 0.42) / 0.58) ** 1.7
        for x in range(width):
            left = (1 - min(1, x / (width * 0.80))) ** 1.3
            alpha = 1 - (1 - 0.89 * left) * (1 - 0.97 * bottom)
            pixels.append((10, 10, 12, round(255 * alpha)))
    image.putdata(pixels)
    image.save(OUTPUT / name, optimize=True)


if __name__ == "__main__":
    OUTPUT.mkdir(exist_ok=True)
    for name, width, height in [
        ("icon-fhd.png", 540, 405), ("icon-hd.png", 290, 218),
        ("splash-fhd.png", 1920, 1080), ("splash-hd.png", 1280, 720), ("splash-sd.png", 720, 480),
    ]:
        brand_art(name, width, height, wordmark=True)
    brand_mark("brand-mark.png", 512)
    hero_placeholder("hero-placeholder.png", 1280, 720)
    placeholder_art("placeholder.png", 360, 540)
    backdrop_shade("backdrop-shade.png", 480, 256)
    # Rounded UI sprites matching Jetfin Desktop & Android TV.
    pill_caps("pill-white", (244, 242, 245, 255))
    pill_caps("pill-dark", (44, 44, 54, 235))
    pill_caps("pill-nav", (38, 38, 48, 255))
    pill_ring_caps("pill-ring", (244, 242, 245, 255), stroke_px=3)
    rounded_ring_png("media-ring.png", 192, 284, 12, (244, 242, 245, 255), stroke_px=3)
    rounded_ring_png("episode-ring.png", 528, 196, 12, (244, 242, 245, 255), stroke_px=3)
    rounded_ring_png("person-ring.png", 184, 224, 12, (244, 242, 245, 255), stroke_px=3)
    dot_png("dot-active.png", 32, 8, (244, 242, 245, 255))
    dot_png("dot-inactive.png", 8, 8, (140, 138, 152, 200))
    circle_png("avatar-circle.png", 64, (45, 45, 58, 255), ring_rgba=(255, 90, 66, 255), ring_px=3)
    search_icon_png("search-icon.png", 32, (184, 180, 194, 255))

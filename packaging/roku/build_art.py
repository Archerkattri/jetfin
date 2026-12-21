"""Render the Jetfin mark from the cubic outlines in ../linux/icons/kattri.svg."""
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont, ImageOps


OUTPUT = Path(__file__).with_name("images")
OBSIDIAN = "#0A0A0C"
CRIMSON = "#C41218"
CORAL = "#FF5A42"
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


def brand_art(name, width, height, *, wordmark=False, placeholder=False):
    image = Image.new("RGB", (width, height), OBSIDIAN)
    draw = ImageDraw.Draw(image)
    if placeholder:
        draw.rounded_rectangle((12, 12, width - 13, height - 13), 28, fill="#151519", outline="#2D2025", width=2)
    center_y = int(height * (0.43 if wordmark else 0.50))
    mark_size = min(width, height) * (0.24 if wordmark else 0.48)
    mark(image, (width // 2, center_y), int(mark_size))
    if wordmark:
        font = ImageFont.load_default(size=round(height * 0.100))
        draw.text((width // 2, int(height * 0.65)), "Jetfin", font=font, fill="#F4F0F2", anchor="mm",
                  stroke_width=max(1, height // 540))
    image.save(OUTPUT / name, optimize=True)


if __name__ == "__main__":
    OUTPUT.mkdir(exist_ok=True)
    for name, width, height in [
        ("icon-fhd.png", 540, 405), ("icon-hd.png", 290, 218),
        ("splash-fhd.png", 1920, 1080), ("splash-hd.png", 1280, 720), ("splash-sd.png", 720, 480),
    ]:
        brand_art(name, width, height, wordmark=True)
    brand_art("placeholder.png", 360, 540, placeholder=True)

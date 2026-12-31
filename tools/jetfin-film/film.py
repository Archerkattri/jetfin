"""Offline Jetfin product film. Run from the repository root. Times are in seconds."""

import argparse
import math
import subprocess
from functools import lru_cache
from statistics import median

from landscape import ROOT, WORK, H, W, linear, paint, s, scene
from layers import layer

# The two full-bleed compositions at 0 and 32 share the same world.
# start, egui state, headline, short caption, camera target (cx, cy, width in egui points)
CUTS = [
    (0, "intro", "", "", None),
    (4, "home", "", "", None),
    (7, "connect", "Your server.", "Connect to Jellyfin", (627, 360, 570)),
    (10, "movies", "Movies", "", None),
    (12, "series", "Series", "", None),
    (14, "search", "Find a title.", "Search your library", (257, 232, 494)),
    (16, "dice", "Surprise me.", "Roll the dice on Home", (640, 360, 478)),
    (17.75, "roll", "Your pick.", "Filter by genre or runtime", (640, 360, 645)),
    (20, "detail", "", "", None),
    (
        21.75,
        "requests",
        "Request a title.",
        "Seerr, Radarr and Sonarr",
        (530, 322, 1020),
    ),
    (23.5, "downloads", "Downloads.", "Track transfers in one place", (355, 284, 693)),
    (25.5, "live", "On air.", "Tune in or record", (320, 253, 580)),
    (27.5, "devices", "Play on TV.", "Control another session", (390, 274, 776)),
    (29.5, "sync", "Watch together.", "Join a SyncPlay group", (436, 296, 864)),
    (32, "cinema", "", "", None),
    (35.5, "cast", "", "", None),
    (38, "pip", "", "", None),
    (40, "music", "Your queue.", "Shuffle, repeat or play next", (343, 222, 682)),
    (42, "playback", "Your player.", "Playback preferences", (738, 329, 811)),
    (44.5, "audio", "Your sound.", "Output and passthrough", (738, 329, 811)),
    (47, "subtitles", "Make it legible.", "Subtitle styling", (738, 329, 811)),
    (49.5, "video", "Tune the picture.", "Video settings", (738, 329, 811)),
    (52, "input", "From the sofa.", "Keyboard and gamepad", (738, 329, 811)),
    (54, "kids", "Kids Mode", "Limit titles by rating", (180, 116, 345)),
    (56, "warm", "Warm Dark", "", None),
    (57.5, "light", "Light", "", None),
    (59, "home", "", "", None),
    (60, "launch", "Launch time", "November 2026", None),
    (65, "memory", "Idle memory", "November 2026", None),
    (70, "windows", "Windows x64", "December 27, 2026", None),
    (76, "end", "", "", None),
]
LENGTH = 80
# Repeat eight bars of the original 120 BPM score, blending between downbeats.
SCORE_EDIT = (
    "[1:a]asplit=2[head][tail];"
    "[head]atrim=end=57.84[a];"
    "[tail]atrim=start=41.36,asetpts=PTS-STARTPTS[b];"
    "[a][b]acrossfade=d=0.48:c1=qsin:c2=qsin[score]"
)

# November README medians. macOS used a different client and readiness signal.
# Each row is platform, measurement, Jetfin, comparison client.
LAUNCH = (
    ("Windows x64", "First window", 57.4, 5418.5),
    ("Linux x64", "First window", 39.2, 577.5),
    ("macOS ARM64", "Launch readiness", 73.5, 721.2),
)
MEMORY = (
    ("Windows x64", "Working set", 238.4, 440.2),
    ("Linux x64", "Resident set", 230.3, 641.7),
    ("macOS ARM64", "Resident set", 63.9, 206.0),
)
# December runs 2–6, in order. Launch detection polled every 50 ms for both.
WINDOWS = (
    (
        "First window",
        "50 ms polling",
        (77.1, 77.8, 170.2, 157, 77),
        (3967.9, 4035.8, 1858.2, 1896.6, 2224.3),
    ),
    (
        "Working set",
        "After 20 s idle",
        (118, 117.7, 120.9, 118, 117.8),
        (343.5, 309.6, 342.1, 350.7, 342.5),
    ),
    (
        "Private memory",
        "After 20 s idle",
        (91, 90.6, 93.7, 90.8, 89.7),
        (290.1, 288.7, 289.2, 296.3, 287.1),
    ),
)
BENCHMARKS = ("launch", "memory", "windows")
SETTINGS = ("playback", "audio", "subtitles", "video", "input")
PANEL_HEIGHTS = {
    "dice": 560,
    "connect": 510,
    "requests": 565,
    "sync": 690,
    "devices": 555,
    "live": 761,
    "kids": 258,
    "music": 486,
    "downloads": 688,
}
SETTINGS_HEIGHT = 506
SETTINGS_HEIGHTS = {"playback": 478, "subtitles": 552}
WHITE = 0xFFF9F8FA
PINK = 0xFFFF6875
SUB = 0xFFCED1DF
XY = s.Rect.MakeXYWH
LOGO = s.Image.open(str(ROOT / "fastlane/metadata/android/en-US/images/icon.png"))


def ease(v):
    v = min(1, max(0, v))
    return v * v * v * (v * (v * 6 - 15) + 10)


def mix(a, b, u):
    return a + (b - a) * u


@lru_cache(None)
def face(weight):
    from fontTools.ttLib import TTFont
    from fontTools.varLib.instancer import instantiateVariableFont

    path = WORK / f"inter-{weight}.ttf"
    if (
        path.exists()
        and path.stat().st_mtime > (ROOT / "assets/fonts/Inter.ttf").stat().st_mtime
    ):
        return s.Typeface.MakeFromFile(str(path))
    f = TTFont(ROOT / "assets/fonts/Inter.ttf")
    if "fvar" in f:
        instantiateVariableFont(f, {"wght": weight}, inplace=True)
    f.save(path)
    return s.Typeface.MakeFromFile(str(path))


def words(c, text, x, y, size, weight=720, color=WHITE, center=False, maxw=1920):
    font = s.Font(face(weight), size)
    font.setSubpixel(True)
    font.setEdging(s.Font.Edging.kAntiAlias)
    width = font.measureText(text)
    if width > maxw:
        font.setSize(size * maxw / width)
        width = maxw
    c.drawString(text, x - width / 2 if center else x, y, font, paint(color))
    return width


def image(c, img, rect, alpha=1):
    if alpha > 0:
        c.drawImageRect(
            img, rect, linear, s.Paint(Alphaf=min(1, alpha), AntiAlias=True)
        )


@lru_cache(None)
def wash():
    surface = s.Surface(1000, 600)
    c = surface.getCanvas()
    c.clear(0xFF0E0E17)
    for x, y, r, color in [
        (166, 210, 500, 0xFF4B1429),
        (922, 510, 500, 0xFF212749),
        (445, 0, 420, 0xFF241523),
    ]:
        grad = s.GradientShader.MakeRadial((x, y), r, [color, color & 0xFFFFFF])
        c.drawPaint(s.Paint(Shader=grad))
    return surface.makeImageSnapshot()


def backdrop(c, t):
    image(c, wash(), XY(-180 + 90 * math.sin(t * 0.42), -135, 2280, 1370))


def lockup(c, x, y, h):
    image(c, LOGO, XY(x, y, h, h))
    words(c, "jetfin", x + h * 1.02, y + h * 0.83, h * 0.90, 735)


def reveal(c, t, text, x, y, size, color=WHITE, weight=760, limit=700):
    v = ease(t / 0.54)
    c.save()
    c.clipRect(XY(x - 4, y - size, limit + 14, size * 1.29))
    words(c, text, x, y + 1.34 * size * (1 - v), size, weight, color, maxw=limit)
    c.restore()


def rim(c, r, radius):
    p = paint(0x4FFFFFFF)
    p.setStyle(s.Paint.kStroke_Style)
    p.setStrokeWidth(2)
    c.drawRoundRect(r, radius, radius, p)


def window(c, name, x, y, w, h, camera, alpha=1):
    r = XY(x, y, w, h)
    c.save()
    c.clipRRect(s.RRect.MakeRectXY(r, 28, 28), True)
    cx, cy, field = camera
    k = w / field
    image(
        c,
        layer(name),
        XY(x + w / 2 - cx * k, y + h / 2 - cy * k, 1280 * k, 720 * k),
        alpha,
    )
    c.restore()
    rim(c, r, 28)


def split(c, name, title, caption, cam, t, p):
    # Glide from the complete panel towards the native control in question.
    cx, cy, field = cam
    hero = name in ("dice", "roll", "connect")
    x = 820 if hero else 720
    width = 1000 if hero else 1100
    height = PANEL_HEIGHTS.get(name, 900 if hero else 720)
    if name in SETTINGS:
        x, width = 728, 1120
        height = SETTINGS_HEIGHTS.get(name, SETTINGS_HEIGHT)
    if name != "dice":
        field *= 1.06 - 0.07 * ease(p * 1.5)
    if name in ("requests", "live", "devices", "downloads", "sync", "search"):
        # Preserve the full left margin while moving past the native top bar.
        cx = field / 2
        top = {
            "requests": 69,
            "live": 68,
            "devices": 69,
            "downloads": 69,
            "sync": 68,
            "search": 65,
        }[name]
        cy = top + height * field / width / 2
    if name in SETTINGS:
        cy = 67 + height * field / width / 2
    dx = 0 if name == "roll" else 240 * (1 - ease(t / 0.61))
    cy = max(
        height / width * field * 0.5 + 2, min(718 - height / width * field * 0.5, cy)
    )
    cx = max(field * 0.5 + 2, min(1278 - field * 0.5, cx))
    # Use the native nine cut-paper poses at the same cadence as Home.
    shot = f"dice-{max(0, min(8, int((t - 0.6) * 12)))}" if name == "dice" else name
    window(c, shot, x + dx, 540 - height / 2, width, height, (cx, cy, field))
    lockup(c, 98, 78, 65)
    lines = title.rsplit(" ", 1) if len(title) > 9 else [title]
    y = 536 if len(lines) > 1 else 562
    for i, line in enumerate(lines):
        reveal(
            c,
            t - 0.38 - 0.08 * i,
            line,
            94,
            y + i * 109,
            111,
            WHITE if not i else PINK,
            770,
            x - 148,
        )
    reveal(
        c,
        t - 0.56,
        caption,
        100,
        y + 109 * (len(lines) - 1) + 80,
        36,
        SUB,
        480,
        x - 152,
    )
    if name in ("connect", "devices", "live"):
        # Give the native action a short remote-selection pulse.
        tx, ty = {
            "connect": (459, 440),
            "devices": (78, 287),
            "live": (360, 194),
        }[name]
        phase = ease((p - 0.55) * 4)
        opacity = math.sin(math.pi * phase)
        if opacity > 0:
            pos = (
                x + dx + width / 2 + (tx - cx) * width / field,
                540 + (ty - cy) * width / field,
            )
            ring = paint((int(210 * opacity) << 24) | 0xFFFFFF)
            ring.setStyle(s.Paint.kStroke_Style)
            ring.setStrokeWidth(3)
            c.drawCircle(*pos, 8 + 28 * phase, ring)


def fullscreen(c, name, title, t, p):
    if name in ("movies", "series"):
        # Track the first shelf. Keep the tabs and filter strip above the crop.
        zoom = 1.78 + 0.05 * ease(p)
        x = -360 * p if name == "movies" else -360 * (1 - p)
        image(c, layer(name), XY(x, -H * zoom * 0.366, W * zoom, H * zoom))
    else:
        # Keep the top bar and its profile pill inside the frame while still moving slightly.
        zoom = 1.0 + 0.02 * ease(p)
        image(
            c, layer(name), XY(-W * (zoom - 1) / 2, 0, W * zoom, H * zoom)
        )
    if title:
        shader = s.GradientShader.MakeLinear(
            [(0, 650), (0, 988)], [0x0007080E, 0xFC07080E]
        )
        c.drawRect(XY(0, 610, W, 470), s.Paint(Shader=shader))
        reveal(c, t - 0.48, title, 92, 976, 103)


def benchmark(c, name, title, date, t):
    # Each pair shares a zero baseline. The bar lengths compare the two clients
    # within a row, since the OS and measurement can change between rows.
    december = name == "windows"
    rows = WINDOWS if december else LAUNCH if name == "launch" else MEMORY
    lockup(c, 100, 71, 68)
    words(c, f"Benchmarks   /   {date}", 1090, 126, 36, 540, SUB, maxw=720)
    reveal(c, t, title, 101, 286, 112, limit=1050)
    words(c, "Median of 5 runs after 1 warmup", 1090, 229, 36, 520, WHITE)
    words(c, "Each pair uses its own scale", 1090, 283, 32, 480, SUB)
    for i, (label, metric, jetfin, other) in enumerate(rows):
        if december:
            jetfin, other = median(jetfin), median(other)
        unit = "ms" if name == "launch" or (december and i == 0) else "MiB"
        y = 403 + 180 * i + 45 * (1 - ease((t - i * 0.1) / 0.55))
        c.drawRect(XY(104, y - 66, 1704, 2), paint(0x33FFFFFF))
        words(c, label, 105, y + 12, 48, 650, maxw=414)
        words(c, metric, 107, y + 63, 32, 480, SUB)
        rival = (
            "Jellyfin Media Player" if label.startswith("macOS") else "Jellyfin Desktop"
        )
        progress = ease((t - 0.17 * i - 0.20) / 0.94)
        for j, (client, value, color) in enumerate(
            [("Jetfin", jetfin, PINK), (rival, other, SUB)]
        ):
            cy = y - 7 + 63 * j
            words(c, client, 561, cy + 12, 34, 620 if not j else 480, color, maxw=347)
            c.drawRoundRect(XY(930, cy - 9, 574, 18), 9, 9, paint(0x18FFFFFF))
            width = 574 * progress * value / max(jetfin, other)
            c.drawRoundRect(XY(930, cy - 9, width, 18), 9, 9, paint(color))
            words(c, f"{value:,.1f} {unit}", 1543, cy + 14, 44, 650, color, maxw=277)
    c.drawRect(XY(104, 877, 1704, 2), paint(0x33FFFFFF))
    if december:
        note = "Optimized Jetfin test build. Jellyfin Desktop reported video initialization warnings."
    else:
        note = "Jellyfin Desktop 2.0.0-dev on Windows and Linux. Jellyfin Media Player 1.12.0 on macOS."
    words(c, note, 105, 963, 34, 480, SUB, maxw=1700)


def frame(c, idx, time):
    start, name, title, caption, cam = CUTS[idx]
    end = CUTS[idx + 1][0] if idx + 1 < len(CUTS) else LENGTH
    t = time - start
    p = max(0, min(1, t / (end - start)))
    if cam or name == "end" or name in BENCHMARKS:
        backdrop(c, start if name in BENCHMARKS else time)
    else:
        c.clear(0xFF090A0E)
    if name == "intro":
        c.save()
        z = 1.26 - 0.26 * ease(p)
        c.translate(1450 * (1 - z), 420 * (1 - z))
        c.scale(z, z)
        scene(c, t)
        c.restore()
        c.drawPaint(
            s.Paint(
                Shader=s.GradientShader.MakeLinear(
                    [(0, 0), (1400, 0)], [0xCC090B17, 0x00090B17]
                )
            )
        )
        v = ease((t - 0.15) / 0.85)
        c.save()
        c.translate(112, 380 + 50 * (1 - v))
        c.scale(v, v)
        lockup(c, 0, 0, 202)
        c.restore()
        reveal(c, t - 0.64, "A native Jellyfin client", 139, 671, 54, WHITE, 520, 1000)
    elif name in BENCHMARKS:
        benchmark(c, name, title, caption, t)
    elif name == "end":
        v = ease(t / 0.54)
        c.save()
        c.translate(605, 316 + 45 * (1 - v))
        lockup(c, 0, 0, 191)
        c.restore()
        reveal(
            c,
            t - 0.12,
            "Windows     macOS     Linux     Android TV",
            500,
            626,
            43,
            WHITE,
            540,
            980,
        )
        reveal(
            c, t - 0.25, "github.com/Archerkattri/jetfin", 606, 728, 42, PINK, 620, 820
        )
    elif name in ("cinema", "cast", "pip"):
        cinema_start = next(cut[0] for cut in CUTS if cut[1] == "cinema")
        pause = next(cut[0] for cut in CUTS if cut[1] == "cast") - cinema_start
        clock = min(time - cinema_start, pause) if name != "pip" else pause + t
        if name == "pip":
            image(c, layer("music"), XY(0, 0, W, H))
            v = ease(t / 0.78)
            size = mix(W, 665, v)
            r = XY((W - 707) * v, 622 * v, size, size * 9 / 16)
            c.save()
            c.clipRRect(s.RRect.MakeRectXY(r, 24 * v, 24 * v), True)
            c.translate(r.left(), r.top())
            c.scale(size / W, size / W)
            scene(c, clock)
            image(c, layer("pip"), XY(0, 0, W, H), v)
            c.restore()
            rim(c, r, 24 * v)
        else:
            if name == "cast":
                zoom = 1 + 0.84 * ease(t / 0.85)
                c.translate((1 - zoom) * W, (1 - zoom) * 144)
                c.scale(zoom, zoom)
            scene(c, clock)
            if name == "cast":
                image(c, layer("cast"), XY(0, 0, W, H))
                reveal(c, t - 0.3, "Who’s that?", 935, 450, 52, WHITE, 760, 434)
                reveal(c, t - 0.42, "Pause for X-Ray", 937, 500, 26, WHITE, 480, 432)
            else:
                image(c, layer("player"), XY(0, 0, W, H), ease((t - 1.28) / 0.42))
                if 0.45 < t < 2.8:
                    words(
                        c, "Do you hear it too?", W / 2, 825, 47, 650, 0xDD050815, True
                    )
                    words(c, "Do you hear it too?", W / 2, 822, 47, 650, WHITE, True)
    elif cam:
        split(c, name, title, caption, cam, t, p)
    else:
        fullscreen(c, name, title, t, p)


def draw(surface, time):
    i = max(j for j, cut in enumerate(CUTS) if time >= cut[0])
    c = surface.getCanvas()
    c.save()
    c.scale(surface.width() / W, surface.height() / H)
    frame(c, i, time)
    t = time - CUTS[i][0]
    # Carry the shelves and theme changes across the screen in staggered strips.
    name = CUTS[i][1]
    if i and t < 0.48 and name not in ("cast", "pip", "roll", *SETTINGS[1:]):
        strips = (
            5 if name in ("home", "movies", "series", "warm", "light", "cinema") else 1
        )
        for row in range(strips):
            v = ease((t - 0.032 * row) / 0.35)
            if v >= 1:
                continue
            edge = W * (1 - v)
            y = row * H / strips
            c.save()
            c.clipRect(XY(0, y, edge, H / strips))
            c.translate(-v * 160, 0)
            frame(c, i - 1, CUTS[i][0] - 0.001)
            c.restore()
            c.drawRect(XY(edge, y, 7 * math.sin(math.pi * v), H / strips), paint(PINK))
    if name in SETTINGS[1:] and t < 0.26:
        c.save()
        bottom = (H + SETTINGS_HEIGHT) / 2
        remaining = SETTINGS_HEIGHT * (1 - ease(t / 0.26))
        c.clipRect(XY(728, bottom - remaining, 1120, remaining))
        frame(c, i - 1, CUTS[i][0] - 0.001)
        c.restore()
    if time > LENGTH - 0.54:
        c.drawColor(int(255 * ease((time - LENGTH + 0.54) / 0.54)) << 24)
    c.restore()


def render(output, fps, width, start=0, stop=LENGTH):
    height = width * 9 // 16
    surface = s.Surface(width, height)
    cmd = [
        "ffmpeg",
        "-v",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "bgra",
        "-s",
        f"{width}x{height}",
        "-r",
        str(fps),
        "-i",
        "-",
        "-vf",
        "scale=out_color_matrix=bt709,format=yuv420p",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-threads",
        "4",
        "-force_key_frames",
        ",".join(str(t - start) for t in (0, 60.5, 76) if start <= t < stop) or "0",
        "-crf",
        "16",
        "-movflags",
        "+faststart",
        str(output),
    ]
    if start == 0 and stop == LENGTH:
        scores = list(WORK.glob("music-*.wav"))
        if len(scores) != 1:
            raise ValueError(f"Expected one music-*.wav in {WORK}, found {len(scores)}")
        pos = cmd.index("-vf")
        cmd[pos:pos] = [
            "-i",
            str(scores[0]),
            "-filter_complex",
            SCORE_EDIT,
            "-map",
            "0:v",
            "-map",
            "[score]",
            "-c:a",
            "aac",
            "-b:a",
            "224k",
            "-t",
            str(LENGTH),
        ]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE) as ff:
        for n in range(round(start * fps), round(stop * fps)):
            # Reuse the settled chart until the next cut.
            time = n / fps
            cut, name, *_ = next(row for row in reversed(CUTS) if row[0] <= time)
            if n == round(start * fps) or name not in BENCHMARKS or time - cut < 2:
                draw(surface, time)
                pixels = surface.makeImageSnapshot().tobytes()
            ff.stdin.write(pixels)
            if n % (fps * 4) == 0:
                print(n / fps, flush=True)
        ff.stdin.close()
        if ff.wait():
            raise RuntimeError("Encoding failed")


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    a.add_argument("--still", nargs="+", type=float)
    a.add_argument("--range", nargs=2, type=float, default=(0, LENGTH))
    a.add_argument("--width", type=int, default=W)
    a.add_argument("--fps", type=int, default=30)
    a.add_argument("--output", default=WORK / "Jetfin.mp4", type=type(WORK))
    args = a.parse_args()
    if args.width < 320 or args.width % 32 or args.fps < 1:
        a.error("Choose a width divisible by 32 (minimum 320) and a positive fps.")
    if not 0 <= args.range[0] < args.range[1] <= LENGTH:
        a.error(f"Choose a range within 0 to {LENGTH} seconds.")
    if args.still and any(not 0 <= t < LENGTH for t in args.still):
        a.error(f"Still times must be at least zero and less than {LENGTH}.")
    if args.still:
        surf = s.Surface(args.width, args.width * 9 // 16)
        for t in args.still:
            draw(surf, t)
            surf.makeImageSnapshot().save(str(WORK / f"frame-{t:g}.jpg"), s.kJPEG, 94)
    else:
        render(args.output, args.fps, args.width, *args.range)

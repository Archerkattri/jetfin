"""Rasterize native egui geometry directly. Each mesh retains its scissor and atlas."""

import json
from functools import lru_cache

from landscape import WORK, linear, np, s


@lru_cache(6)
def layer(shot):
    folder = WORK / "draw" / shot
    cache = WORK / "cache" / f"{shot}.png"
    cache.parent.mkdir(exist_ok=True)
    if cache.exists() and cache.stat().st_mtime_ns > max(
        p.stat().st_mtime_ns for p in folder.iterdir()
    ):
        return s.Image.open(str(cache)).makeRasterImage()
    surface = s.Surface(2560, 1440)
    c = surface.getCanvas()
    c.clear(0)
    c.scale(2, 2)
    shaders = {}
    for file, (w, h), rect, vertices, indices in json.loads(
        (folder / "layers.json").read_text()
    ):
        if not indices:
            continue
        if file not in shaders:
            array = np.fromfile(folder / file, np.uint8).reshape(h, w, 4)
            tex = s.Image.fromarray(
                array,
                colorType=s.ColorType.kRGBA_8888_ColorType,
                alphaType=s.AlphaType.kPremul_AlphaType,
            )
            shaders[file] = tex.makeShader(s.TileMode.kClamp, s.TileMode.kClamp, linear)
        points, uv, colors = [], [], []
        for x, y, u, v, r, g, b, a in vertices:
            points.append(s.Point(x, y))
            uv.append(s.Point(u * w, v * h))
            colors.append(s.Color(int(r), int(g), int(b), int(a)))
        mesh = s.Vertices(s.Vertices.kTriangles_VertexMode, points, uv, colors, indices)
        c.save()
        c.clipRect(s.Rect.MakeLTRB(*rect))
        c.drawVertices(mesh, s.Paint(Shader=shaders[file]))
        c.restore()
    result = surface.makeImageSnapshot()
    result.save(str(cache), s.kPNG)
    return result


def proof(names):
    surf = s.Surface(1440, 295 * ((len(names) + 2) // 3))
    c = surf.getCanvas()
    c.clear(0xFF344052)
    for i, name in enumerate(names):
        x = i % 3 * 480
        y = i // 3 * 295
        c.drawImageRect(layer(name), s.Rect.MakeXYWH(x, y, 480, 270), linear)
        c.drawString(
            name,
            x + 10,
            y + 287,
            s.Font(s.Typeface.MakeFromFile(str(WORK / "inter-520.ttf")), 15),
            s.Paint(Color=s.ColorWHITE),
        )
    surf.makeImageSnapshot().save(str(WORK / "proof.jpg"), s.kJPEG, 90)


if __name__ == "__main__":
    import sys

    proof(
        sys.argv[1:]
        or sorted(p.parent.name for p in (WORK / "draw").glob("*/layers.json"))
    )

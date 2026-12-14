"""Draw ALFRED's macOS icon: its pixel bat, in chrome, on a black glass squircle.

Matches a dark, grayscale desktop: no colour, a soft glass rim, brushed-chrome emblem.
Writes assets/macos/ALFRED.png (1024 px) and, with --icns, assets/macos/ALFRED.icns
(needs macOS's iconutil).

    .venv/bin/python tools/make_mac_icon.py --icns
"""
from __future__ import annotations

import argparse
import math
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "assets" / "macos"
S = 4                       # supersampling
N = 1024 * S                # canvas
TILE = 824 * S              # Apple's icon grid: 824 px tile inside 1024
OFF = (N - TILE) // 2


def squircle(size: int, n: float = 5.0) -> Image.Image:
    """Superellipse mask, close to the macOS app tile."""
    m = Image.new("L", (size, size), 0)
    pts = []
    for i in range(720):
        t = 2 * math.pi * i / 720
        c, s = math.cos(t), math.sin(t)
        x = abs(c) ** (2 / n) * (1 if c >= 0 else -1)
        y = abs(s) ** (2 / n) * (1 if s >= 0 else -1)
        pts.append(((x + 1) / 2 * (size - 1), (y + 1) / 2 * (size - 1)))
    ImageDraw.Draw(m).polygon(pts, fill=255)
    return m


def vgrad(w: int, h: int, stops: list[tuple[float, int]]) -> Image.Image:
    """Vertical grayscale gradient through (position 0-1, value) stops."""
    col = Image.new("L", (1, h))
    px = col.load()
    for y in range(h):
        t = y / max(h - 1, 1)
        for (p0, v0), (p1, v1) in zip(stops, stops[1:]):
            if p0 <= t <= p1:
                k = (t - p0) / (p1 - p0) if p1 > p0 else 0
                px[0, y] = round(v0 + (v1 - v0) * k)
                break
    return col.resize((w, h))


def pixel_bat(width: int) -> Image.Image:
    """ALFRED's own pixel bat (Icons/Trasparent.png), recoloured as worn chrome: its black base
    becomes light grey and its blue-grey speckles brighter still, so it reads on black glass.
    Returned as an RGBA image `width` px wide."""
    src = Image.open(ROOT / "Icons" / "Trasparent.png").convert("RGBA")
    src = src.crop(src.getchannel("A").getbbox())
    h = round(src.height * width / src.width)
    src = src.resize((width, h), Image.LANCZOS)
    lum = src.convert("L").point(lambda v: min(255, round(118 + v * 2.3)))
    # chrome: bright crown, a darker band below the wings' top, light lower edge
    shade = vgrad(width, h, [(0, 255), (0.28, 246), (0.50, 165), (0.68, 214), (1, 178)])
    g = ImageChops.multiply(lum, shade).point(lambda v: min(255, round(v * 1.22)))
    return Image.merge("RGBA", (g, g, g, src.getchannel("A")))


def render() -> Image.Image:
    canvas = Image.new("RGBA", (N, N), (0, 0, 0, 0))
    mask = squircle(TILE)

    # Drop shadow under the tile
    sh = Image.new("L", (N, N), 0)
    sh.paste(mask, (OFF, OFF + 12 * S))
    sh = sh.filter(ImageFilter.GaussianBlur(18 * S)).point(lambda v: v * 0.55)
    canvas.paste(Image.new("RGBA", (N, N), (0, 0, 0, 255)), (0, 0), sh)

    # Black glass: graphite at the top to near-black at the bottom
    g = vgrad(TILE, TILE, [(0, 46), (0.45, 22), (1, 8)])
    tile = Image.merge("RGBA", (g, g, g, mask))

    # A faint glow behind the emblem
    glow = Image.new("L", (TILE, TILE), 0)
    r = int(TILE * 0.36)
    ImageDraw.Draw(glow).ellipse((TILE // 2 - r, int(TILE * 0.52) - r, TILE // 2 + r, int(TILE * 0.52) + r), fill=40)
    glow = glow.filter(ImageFilter.GaussianBlur(70 * S))
    tile = Image.alpha_composite(tile, Image.merge("RGBA", (glow, glow, glow, ImageChops.multiply(glow, mask).point(lambda v: min(255, v * 4)))))

    # The bat: ALFRED's pixel bat in worn chrome, with a soft shadow on the glass
    bat = pixel_bat(int(TILE * 0.80))
    bx, by = (TILE - bat.width) // 2, int(TILE * 0.535) - bat.height // 2
    bm = Image.new("L", (TILE, TILE), 0)
    bm.paste(bat.getchannel("A"), (bx, by))
    es = bm.filter(ImageFilter.GaussianBlur(10 * S)).point(lambda v: v * 0.7)
    tile.paste(Image.new("RGBA", (TILE, TILE), (0, 0, 0, 255)), (0, 6 * S), es)
    tile.alpha_composite(bat, (bx, by))

    # Glass rim: bright at the top edge, fading out by the middle
    inner = squircle(TILE - 6 * S)
    ring = mask.copy()
    ring.paste(0, (3 * S, 3 * S), inner)
    fade = vgrad(TILE, TILE, [(0, 150), (0.5, 22), (1, 40)])
    tile.paste(Image.new("RGBA", (TILE, TILE), (255, 255, 255, 255)), (0, 0), ImageChops.multiply(ring, fade))

    # Sheen across the top third
    sheen = vgrad(TILE, TILE, [(0, 26), (0.33, 0), (1, 0)])
    tile.paste(Image.new("RGBA", (TILE, TILE), (255, 255, 255, 255)), (0, 0), ImageChops.multiply(sheen, mask))

    canvas.alpha_composite(tile, (OFF, OFF))
    return canvas.resize((1024, 1024), Image.LANCZOS)


def write_icns(png: Image.Image, dest: Path) -> None:
    if not shutil.which("iconutil"):
        sys.exit("iconutil not found (macOS only)")
    with tempfile.TemporaryDirectory() as td:
        iconset = Path(td) / "ALFRED.iconset"
        iconset.mkdir()
        for size in (16, 32, 128, 256, 512):
            png.resize((size, size), Image.LANCZOS).save(iconset / f"icon_{size}x{size}.png")
            png.resize((size * 2, size * 2), Image.LANCZOS).save(iconset / f"icon_{size}x{size}@2x.png")
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(dest)], check=True)


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--icns", action="store_true", help="also write ALFRED.icns (macOS)")
    args = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    img = render()
    img.save(OUT / "ALFRED.png")
    print(f"wrote {OUT / 'ALFRED.png'}")
    if args.icns:
        write_icns(img, OUT / "ALFRED.icns")
        print(f"wrote {OUT / 'ALFRED.icns'}")


if __name__ == "__main__":
    main()

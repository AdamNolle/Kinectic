"""Generate the app icon from the viewer's sensor sprite. Requires Pillow."""

import io
import re
import struct
from pathlib import Path

from PIL import Image, ImageDraw


ROOT = Path(__file__).resolve().parents[1]
SIZES = (16, 20, 24, 32, 40, 48, 64, 96, 128, 256)
TINY_SENSOR = (
    " ########## ",
    "############",
    "## ## ## ###",
    "## ## ## ###",
    "############",
    " ########## ",
    "     ##     ",
    "    ####    ",
    "   ######   ",
)


def viewer_sprite():
    source = (ROOT / "src" / "pixels.rs").read_text(encoding="utf-8")
    sprite = re.search(r"const SENSOR:.*?=\s*\[(.*?)\];", source, re.DOTALL)
    return tuple(re.findall(r'"([ #]+)"', sprite.group(1)))


def bevel_outline(size, cut, inset=0):
    lo, hi = inset, size - 1 - inset
    return (
        (lo + cut, lo), (hi - cut, lo), (hi, lo + cut),
        (hi, hi - cut), (hi - cut, hi), (lo + cut, hi),
        (lo, hi - cut), (lo, lo + cut),
    )


def draw_icon(size, sprite):
    cut = max(2, round(size * 0.12))
    edge = max(1, round(size * 0.025))
    mask = Image.new("L", (size, size))
    ImageDraw.Draw(mask).polygon(bevel_outline(size, cut), fill=255)
    face_mask = Image.new("L", (size, size))
    ImageDraw.Draw(face_mask).polygon(bevel_outline(size, cut - 1, edge), fill=255)

    tile = Image.new("RGBA", (size, size), (51, 17, 107))
    tile.putalpha(mask)
    face = Image.new("RGBA", tile.size)
    gradient = ImageDraw.Draw(face)
    for y in range(size):
        levels = tuple(
            start + round((end - start) * y / (size - 1))
            for start, end in zip((126, 60, 230), (88, 26, 194))
        )
        gradient.line((0, y, size - 1, y), fill=(*levels, 255))
    tile.paste(face, mask=face_mask)

    columns, rows = len(sprite[0]), len(sprite)
    width = columns if size <= 20 else round(size * 0.76)
    height = round(width * rows / columns)
    left = (size - width) // 2
    top = (size - height) // 2

    painter = ImageDraw.Draw(tile)
    for y, row in enumerate(sprite):
        for x, value in enumerate(row):
            if value == "#":
                painter.rectangle(
                    (
                        left + round(x * width / columns),
                        top + round(y * height / rows),
                        left + round((x + 1) * width / columns) - 1,
                        top + round((y + 1) * height / rows) - 1,
                    ),
                    fill=(250, 249, 255, 255),
                )
    return tile


def write_ico(path, images):
    entries = []
    offset = 6 + 16 * len(images)
    for size, png in images:
        side = size if size < 256 else 0
        entries.append(struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(png), offset))
        offset += len(png)
    with path.open("wb") as out:
        out.write(struct.pack("<HHH", 0, 1, len(images)))
        out.writelines(entries)
        out.writelines(png for _, png in images)


def main():
    sprite = viewer_sprite()
    images = []
    for size in SIZES:
        icon = draw_icon(size, TINY_SENSOR if size == 16 else sprite)
        png = io.BytesIO()
        icon.save(png, format="PNG", optimize=True)
        images.append((size, png.getvalue()))
    assets = ROOT / "assets"
    (assets / "kinectic.png").write_bytes(images[-1][1])
    write_ico(assets / "kinectic.ico", images)


if __name__ == "__main__":
    main()

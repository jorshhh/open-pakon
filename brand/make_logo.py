"""
The logo as strict pixel art: brand/logo.txt holds every pixel of the sprite
(one character per pixel, a 13-colour palette, "." for transparent), and this
script turns it into the PNG and SVG and checks that both match it exactly.

The artwork (brand/artwork.jpeg) is a 200 x 200 sprite scaled up 10.24x onto
black and saved as JPEG. `extract` recovers that sprite: one colour per grid
cell, the black background and the stray line off the right side cut away,
JPEG noise snapped to the palette, and single pixels that match none of their
neighbours (half-tone blends on edges) set to their neighbours' colour.

    python brand/make_logo.py extract [ARTWORK]   artwork -> brand/logo.txt
    python brand/make_logo.py [OUT_SVG ...]       brand/logo.txt -> every image

Writes brand/logo.png (1 px per pixel, RGBA, alpha 0 or 255) and
brand/logo.svg (one path per colour, crisp edges), a copy of the SVG at each
OUT_SVG, and the website's images, all at whole-number scales but the favicon:

  website/src/assets/logo.png              the sprite, for the header
  website/src/assets/icon.png              x3 on a 512 px square
  website/src/assets/apple-touch-icon.png  x1 on a 180 px square
  website/src/assets/favicon-32.png        icon.png scaled down smoothly
  website/src/assets/og.png                x3 on the social-preview card

The app icons are drawn from brand/logo.png when the apps are built
(packaging/macos/make_icon.py, packaging/windows/build.sh,
packaging/linux/build-deb.sh).
"""
import re
import sys
from collections import deque
from pathlib import Path

import numpy as np
from PIL import Image

BRAND = Path(__file__).resolve().parent
TXT, PNG, SVG = BRAND / "logo.txt", BRAND / "logo.png", BRAND / "logo.svg"
ASSETS = BRAND.parent / "website" / "src" / "assets"
# the social-preview card: its paper, the dots on it (1 px every 20 px from
# (2, 2)), the area right of the text the sprite owns, and the sprite's centre
OG_PAPER, OG_DOT, OG_PITCH = (244, 241, 234), (220, 216, 208), 20
OG_AREA, OG_CENTRE, OG_SCALE = (700, 90, 1200, 605), (948, 305), 3

GRID = 200          # the artwork's sprite is GRID x GRID cells
INSET = 3           # artwork px skipped at each cell edge (JPEG ringing)
BLACK = 12          # background is 0..~3; the navy outline has blue >= 26
LINE = 3            # the stray line off the right side is 2 px tall
MERGE = 18          # colours this close (RGB distance) are one palette entry
MIN_USE = 80        # entries used by fewer pixels are blends: snap them away
CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZ"     # palette, darkest first


# --- extract: artwork -> pixel map ---------------------------------------

def cells(art):
    """The artwork's sprite: per grid cell, the median of its inner pixels."""
    a = np.asarray(Image.open(art).convert("RGB")).astype(float)
    p = a.shape[1] / GRID
    out = np.zeros((GRID, GRID, 3))
    for j in range(GRID):
        y0, y1 = round(j * p) + INSET, round((j + 1) * p) - INSET
        for i in range(GRID):
            x0, x1 = round(i * p) + INSET, round((i + 1) * p) - INSET
            out[j, i] = np.median(a[y0:y1, x0:x1].reshape(-1, 3), 0)
    return out.round().astype(int)


def cut_out(c):
    """Opaque mask: all but the near-black cells connected to the border,
    without the thin line running off the right side; cropped to fit."""
    h, w, _ = c.shape
    dark = c.max(2) <= BLACK
    bg = np.zeros((h, w), bool)
    q = deque((y, x) for y in range(h) for x in range(w)
              if (y in (0, h - 1) or x in (0, w - 1)) and dark[y, x])
    for p in q:
        bg[p] = True
    while q:
        y, x = q.popleft()
        for ny, nx in ((y + 1, x), (y - 1, x), (y, x + 1), (y, x - 1)):
            if 0 <= ny < h and 0 <= nx < w and dark[ny, nx] and not bg[ny, nx]:
                bg[ny, nx] = True
                q.append((ny, nx))
    op = ~bg
    line = np.nonzero(op[:, w - 1])[0]
    x = w - 1
    while x > 0 and 0 < op[:, x].sum() <= LINE:
        op[:, x] = False
        x -= 1
    # its stub where it meets the body: end those rows on the line between
    # the outline's ends just above and below them
    if len(line):
        top, bot = line.min() - 1, line.max() + 1
        e0, e1 = np.nonzero(op[top])[0].max(), np.nonzero(op[bot])[0].max()
        for r in line:
            op[r, round(e0 + (e1 - e0) * (r - top) / (bot - top)) + 1:] = False
    ys, xs = np.nonzero(op)
    box = np.s_[ys.min():ys.max() + 1, xs.min():xs.max() + 1]
    return c[box], op[box]


def palette(px):
    """Group colours within MERGE of a group's first (commonest) colour; keep
    the groups used by at least MIN_USE pixels, each as its weighted mean."""
    cols, cnt = np.unique(px, axis=0, return_counts=True)
    heads, groups = [], []
    for k in np.argsort(-cnt, kind="stable"):
        if heads:
            d = np.sqrt(((np.array(heads) - cols[k]) ** 2).sum(1))
            if d.min() <= MERGE:
                groups[d.argmin()].append(k)
                continue
        heads.append(cols[k])
        groups.append([k])
    pal = [np.average(cols[g], axis=0, weights=cnt[g]).round().astype(int)
           for g in groups if cnt[g].sum() >= MIN_USE]
    return np.array(sorted(pal, key=lambda v: (v.sum(), tuple(v))))


def despeckle(idx):
    """Set each pixel that matches none of its 8 neighbours to their
    commonest colour. Dither (checkerboard) keeps its diagonal matches."""
    h, w = idx.shape
    p = np.pad(idx, 1, constant_values=-1)
    nb = [p[1 + dy:h + 1 + dy, 1 + dx:w + 1 + dx]
          for dy in (-1, 0, 1) for dx in (-1, 0, 1) if dy or dx]
    lone = (idx >= 0) & ~np.any([n == idx for n in nb], axis=0)
    out = idx.copy()
    for y, x in zip(*np.nonzero(lone)):
        v, c = np.unique([n[y, x] for n in nb if n[y, x] >= 0], return_counts=True)
        out[y, x] = v[c.argmax()]
    return out


def extract(art):
    c, op = cut_out(cells(art))
    pal = palette(c[op])
    idx = ((c[:, :, None, :] - pal[None, None]) ** 2).sum(3).argmin(2)
    idx[~op] = -1
    idx = despeckle(idx)
    lines = ["# brand/logo.txt: the logo, one character per pixel; '.' is transparent.",
             "# Edit freely, then run: python brand/make_logo.py", ""]
    lines += [f"{CHARS[k]} #{r:02x}{g:02x}{b:02x}" for k, (r, g, b) in enumerate(pal)]
    lines.append("")
    lines += ["".join("." if v < 0 else CHARS[v] for v in row) for row in idx]
    TXT.write_text("\n".join(lines) + "\n")
    print(f"{TXT.relative_to(BRAND.parent)}: {idx.shape[1]} x {idx.shape[0]}, {len(pal)} colours")


# --- build: pixel map -> PNG, SVG ----------------------------------------

def load():
    """The pixel map: {char: (r, g, b)} and the rows."""
    pal, rows = {}, []
    for line in TXT.read_text().splitlines():
        if not line or line.startswith("#"):
            continue
        m = re.fullmatch(r"(\S) #([0-9a-f]{6})", line)
        if m:
            pal[m[1]] = tuple(int(m[2][i:i + 2], 16) for i in (0, 2, 4))
        else:
            rows.append(line)
    assert len({len(r) for r in rows}) == 1, "rows differ in length"
    bad = set("".join(rows)) - set(pal) - {"."}
    assert not bad, f"characters not in the palette: {sorted(bad)}"
    return pal, rows


def png(pal, rows):
    out = np.zeros((len(rows), len(rows[0]), 4), np.uint8)
    for y, row in enumerate(rows):
        for x, ch in enumerate(row):
            if ch != ".":
                out[y, x] = (*pal[ch], 255)
    return Image.fromarray(out)


def runs(rows, ch):
    """Horizontal runs of `ch`, as (x, y, length)."""
    for y, row in enumerate(rows):
        for m in re.finditer(re.escape(ch) + "+", row):
            yield m.start(), y, m.end() - m.start()


def svg(pal, rows):
    """One path per colour, each run a 1-px-tall rectangle on whole units."""
    w, h = len(rows[0]), len(rows)
    paths = []
    for ch, (r, g, b) in pal.items():
        d = "".join(f"M{x} {y}h{n}v1h-{n}z" for x, y, n in runs(rows, ch))
        if d:
            paths.append(f'<path fill="#{r:02x}{g:02x}{b:02x}" d="{d}"/>')
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" '
            f'width="{w * 4}" height="{h * 4}" shape-rendering="crispEdges">\n'
            + "\n".join(paths) + "\n</svg>\n")


def check(pal, rows):
    """The written PNG and SVG hold exactly the pixel map."""
    want = np.asarray(png(pal, rows))
    got = np.asarray(Image.open(PNG).convert("RGBA"))
    assert (got == want).all(), "PNG differs from the pixel map"
    assert set(np.unique(got[:, :, 3])) <= {0, 255}, "PNG has partial alpha"
    grid = [["."] * len(rows[0]) for _ in rows]
    hexes = {f"#{r:02x}{g:02x}{b:02x}": ch for ch, (r, g, b) in pal.items()}
    for fill, d in re.findall(r'<path fill="(#[0-9a-f]{6})" d="([^"]*)"/>', SVG.read_text()):
        for x, y, n, n2 in re.findall(r"M(\d+) (\d+)h(\d+)v1h-(\d+)z", d):
            assert n == n2
            for i in range(int(x), int(x) + int(n)):
                assert grid[int(y)][i] == ".", "SVG paths overlap"
                grid[int(y)][i] = hexes[fill]
    assert ["".join(r) for r in grid] == rows, "SVG differs from the pixel map"


def scaled(sprite, k):
    return sprite.resize((sprite.width * k, sprite.height * k), Image.NEAREST)


def on_square(im, size):
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    out.alpha_composite(im, ((size - im.width) // 2, (size - im.height) // 2))
    return out


def og(sprite):
    """The social-preview card with the sprite redrawn on its right."""
    card = Image.open(ASSETS / "og.png").convert("RGBA")
    x0, y0, x1, y1 = OG_AREA
    area = Image.new("RGBA", (x1 - x0, y1 - y0), OG_PAPER + (255,))
    for y in range(y0, y1):
        for x in range(x0, x1):
            if x % OG_PITCH == 2 and y % OG_PITCH == 2:
                area.putpixel((x - x0, y - y0), OG_DOT + (255,))
    card.paste(area, (x0, y0))
    big = scaled(sprite, OG_SCALE)
    card.alpha_composite(big, (OG_CENTRE[0] - big.width // 2, OG_CENTRE[1] - big.height // 2))
    return card.convert("RGB")


def website(sprite):
    sprite.save(ASSETS / "logo.png", optimize=True)
    icon = on_square(scaled(sprite, 512 // sprite.width), 512)
    icon.save(ASSETS / "icon.png", optimize=True)
    on_square(sprite, 180).save(ASSETS / "apple-touch-icon.png", optimize=True)
    icon.resize((32, 32), Image.LANCZOS).save(ASSETS / "favicon-32.png", optimize=True)
    og(sprite).save(ASSETS / "og.png", optimize=True)


def build(extra):
    pal, rows = load()
    sprite = png(pal, rows)
    sprite.save(PNG, optimize=True)
    text = svg(pal, rows)
    SVG.write_text(text)
    check(pal, rows)
    website(sprite)
    for out in extra:
        Path(out).expanduser().write_text(text)
    used = len(set("".join(rows)) - {"."})
    print(f"{len(rows[0])} x {len(rows)} px, {used} colours: logo.png and logo.svg match logo.txt;"
          " website images written")


if __name__ == "__main__":
    if sys.argv[1:2] == ["extract"]:
        extract(sys.argv[2] if len(sys.argv) > 2 else BRAND / "artwork.jpeg")
    else:
        build(sys.argv[1:])

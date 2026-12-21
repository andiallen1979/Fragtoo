#!/usr/bin/env python3
"""Cut the Calamares branding image set for fragtoo out of one source artwork.

Usage:
    make_set.py [SOURCE.png] [OUT_DIR]

SOURCE  square-ish cover art (default: source/placeholder-cover.png, 1024x1024)
OUT_DIR output branding component (default: fragtoo/)

Every crop box below is in pixels of the 1024x1024 placeholder art.  When the
final art replaces it, either redraw the same layout at 1024x1024 or adjust the
boxes (they are all at the top of this file) and re-run.
"""
from pathlib import Path
import sys

from PIL import Image, ImageDraw, ImageEnhance

HERE = Path(__file__).resolve().parent
SRC = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE / "source" / "placeholder-cover.png"
OUT = Path(sys.argv[2]) if len(sys.argv) > 2 else HERE / "fragtoo"

# --- crop boxes in the 1024x1024 source -------------------------------------
WELCOME_BOX = (0, 20, 1024, 500)      # ratio 1024:480 = 640:300, logo + tagline + character head
BANNER_BOX = (60, 20, 980, 212)       # whole logo lockup (wreath + wordmark), aspect-fit into 460x64
EMBLEM_BOX = (735, 663, 855, 783)     # square around the F emblem on its banner
WALL_BOX = (60, 300, 1024, 927)       # 964:627 = 800:520, full character + muzzle flash
WIDE_BOX = (0, 300, 1024, 876)        # 1024:576 = 1920:1080, alternate for fullscreen

BANNER_BG = (27, 16, 40)              # #1B1028, matches style.SidebarBackground
WALL_DIM = 0.42                       # keep page text readable over the wallpaper


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    im = Image.open(SRC).convert("RGB")

    # productWelcome 640x300 (2x the 320x150 recommendation; the welcome page scales to fit)
    im.crop(WELCOME_BOX).resize((640, 300), Image.LANCZOS).save(OUT / "welcome.png", optimize=True)

    # productBanner 460x64: fit the lockup by height, feather its edges into a flat strip
    lock = im.crop(BANNER_BOX)
    w = round(lock.width * 64 / lock.height)
    small = lock.resize((w, 64), Image.LANCZOS)
    alpha = Image.new("L", (w, 64), 255)
    d = ImageDraw.Draw(alpha)
    for i in range(28):
        v = int(255 * i / 28)
        d.line([(i, 0), (i, 64)], fill=v)
        d.line([(w - 1 - i, 0), (w - 1 - i, 64)], fill=v)
    sa = small.convert("RGBA")
    sa.putalpha(alpha)
    strip = Image.new("RGB", (460, 64), BANNER_BG)
    strip.paste(sa, ((460 - w) // 2, 0), sa)
    strip.save(OUT / "banner.png", optimize=True)

    # productLogo / productIcon 256x256: the F emblem (drawn at 80x80 and as window icon)
    emblem = im.crop(EMBLEM_BOX).resize((256, 256), Image.LANCZOS)
    emblem.save(OUT / "logo.png", optimize=True)
    emblem.save(OUT / "icon.png", optimize=True)

    # productWallpaper 800x520 (default window size, tiled), dimmed
    wall = im.crop(WALL_BOX).resize((800, 520), Image.LANCZOS)
    ImageEnhance.Brightness(wall).enhance(WALL_DIM).save(OUT / "wallpaper.png", optimize=True)
    # same for a fullscreen installer window (16:9), not referenced by branding.desc
    wide = im.crop(WIDE_BOX).resize((1920, 1080), Image.LANCZOS)
    ImageEnhance.Brightness(wide).enhance(WALL_DIM).save(OUT / "wallpaper-1080p.png", optimize=True)

    # slideshow image (kept bright), 800x520
    wall.save(OUT / "slideshow.png", optimize=True)

    for p in sorted(OUT.glob("*.png")):
        with Image.open(p) as i:
            print(f"{p.name:24s} {i.width}x{i.height}  {p.stat().st_size} B")


if __name__ == "__main__":
    main()

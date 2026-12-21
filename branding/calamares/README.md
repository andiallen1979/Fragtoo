# fragtoo — Calamares installer branding (placeholder)

A drop-in Calamares branding component cut from the sample cover art
(`source/placeholder-cover.png`). Every image here is a **placeholder**: swap
the files 1:1 when the final art arrives, or replace the source and re-run
`make_set.py`.

## Files

| file | size | Calamares slot | where it shows |
|---|---|---|---|
| `fragtoo/welcome.png` | 640×300 | `productWelcome` | welcome page, under the welcome text (2× the 320×150 recommendation; the page scales it to fit) |
| `fragtoo/banner.png` | 460×64 | `productBanner` | optional strip above the welcome text (drawn at natural size) |
| `fragtoo/logo.png` | 256×256 | `productLogo` | sidebar mark, drawn at 80×80 (the F emblem) |
| `fragtoo/icon.png` | 256×256 | `productIcon` | window / taskbar icon (same F emblem) |
| `fragtoo/wallpaper.png` | 800×520 | `productWallpaper` | behind every page, **tiled**; 800×520 = the default window size, dimmed to 42 % so text stays readable |
| `fragtoo/wallpaper-1080p.png` | 1920×1080 | — (optional) | swap in for `wallpaper.png` if `windowExpanding: fullscreen` |
| `fragtoo/slideshow.png` | 800×520 | `slideshow: [ "slideshow.png" ]` | shown while the install runs (kept at full brightness) |
| `fragtoo/branding.desc` | — | — | the component descriptor (strings, images, sidebar colours) |

`branding.desc` also sets the sidebar colours sampled from the art:
`#1B1028` background, `#F2E8FF` text, `#7B3FE4` current step, `#FFFFFF`
current text. `componentName` is `fragtoo` and must match the directory name.

## Install into the live ISO

```sh
cp -r branding/calamares/fragtoo /usr/share/calamares/branding/fragtoo
# /etc/calamares/settings.conf:   branding: fragtoo
```

## Using the final art

- Same shapes as above → overwrite the PNGs (keep the names).
- New composition → put the new artwork at `source/placeholder-cover.png`
  (or pass a path) and adjust the crop boxes at the top of `make_set.py`:

```sh
python3 branding/calamares/make_set.py [SOURCE.png] [OUT_DIR]
```

Notes: the welcome image is any ratio and scaled to fit the window;
`productWallpaper` is tiled, not stretched, so it should be exactly the window
size; the banner is drawn at natural size (keep it 64 px tall, ≤ 460 wide).
`slideshow` is a required key in `branding.desc` — an image list (`[ "file.png" ]`,
one image per 2 s) avoids needing a QML slideshow for now.

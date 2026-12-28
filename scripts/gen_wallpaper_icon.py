"""The Wallpaper tab's icon: one of the folded-silk wallpapers Lucent draws, cut to the rounded tile of the other tabs.

Run: python -P scripts/gen_wallpaper_icon.py <folds.png>  (a picture written by `cargo test live_wallpapers -- --ignored`)
"""
import sys
from pathlib import Path

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parent))
from gen_settings_icons import RADIUS, SIZE, rounded_mask

im = Image.open(sys.argv[1]).convert("RGB")
side = im.height * 3 // 4
x, y = im.width // 2 - side // 3, im.height // 8
tile = np.asarray(im.crop((x, y, x + side, y + side)).resize((SIZE, SIZE), Image.LANCZOS), dtype=np.float64)
# The light the other tiles have: a little brighter at the top.
tile = np.clip(tile * np.linspace(1.18, 0.95, SIZE)[:, None, None], 0, 255)
rgba = np.dstack([tile, rounded_mask(SIZE, RADIUS * SIZE) * 255])
out = Path(__file__).resolve().parent.parent / "crates" / "lucent-app" / "assets" / "settings" / "wallpaper.png"
Image.fromarray(np.round(rgba).astype(np.uint8), "RGBA").save(out)
print(out)

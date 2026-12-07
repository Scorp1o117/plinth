"""Subsets Resource Han Rounded CN (TTF, OFL 1.1) to woff2 for the Plinth UI. See FONTS.md.

    python design/fonts/subset.py <dir with ResourceHanRoundedCN-*.ttf> <dir with the 3500-character list c3500.txt>

The full fonts (13 MB each) stay outside the repo. Needs fonttools + brotli (a venv under <toolchains>).
Character set = Basic Latin + Latin-1 + General Punctuation + CJK symbols and punctuation + full-width forms
+ 3500 common characters + GB2312 level 1 + every non-ASCII character found in the UI sources.
"""
import os
import sys
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont

src_dir, list_dir = Path(sys.argv[1]), Path(sys.argv[2])
here = Path(__file__).resolve().parent
repo = here.parent.parent
# The woff2 files are committed twice: the mockups load them from their own folder, the desktop UI from its own.
out_dirs = [repo / "design/mockups/fonts", repo / "crates/plinth-desktop/ui/fonts"]
WEIGHTS = {"Regular": "400", "Medium": "500", "Bold": "700"}

chars = set()
for lo, hi in [(0x20, 0x7E), (0xA0, 0xFF), (0x2000, 0x206F), (0x3000, 0x303F), (0xFF00, 0xFFEF)]:
    chars.update(chr(c) for c in range(lo, hi + 1))

common = (list_dir / "c3500.txt").read_text(encoding="utf-8-sig")
chars.update(c for c in common if "\u4e00" <= c <= "\u9fff")
# GB2312 level 1 (rows 16-55, 3755 characters) covers what the 2013 table's level 1 has beyond the 1988 list.
for hi in range(0xB0, 0xD8):
    for lo in range(0xA1, 0xFF):
        try:
            chars.add(bytes([hi, lo]).decode("gb2312"))
        except UnicodeDecodeError:
            pass

# Every non-ASCII character used by the UI, the mockups and the Rust strings shown in the UI.
roots = [repo / "crates/plinth-desktop/ui", repo / "crates/plinth-desktop/src", repo / "design/mockups"]
skip = {"vendor", "node_modules", "screenshots", "fonts"}
scanned = 0
for root in roots:
    for dirpath, dirnames, files in os.walk(root):
        dirnames[:] = [d for d in dirnames if d not in skip]
        for f in files:
            if f.endswith((".js", ".mjs", ".html", ".css", ".rs", ".json", ".svg")):
                try:
                    text = (Path(dirpath) / f).read_text(encoding="utf-8")
                except (UnicodeDecodeError, OSError):
                    continue
                scanned += 1
                chars.update(c for c in text if ord(c) > 0x7F and c.isprintable())

# Only characters the font has can be kept; report the rest so fallbacks are known.
cmap = TTFont(src_dir / "ResourceHanRoundedCN-Regular.ttf", lazy=True).getBestCmap()
missing = sorted(c for c in chars if ord(c) not in cmap)
print(f"{len(chars)} characters wanted from {scanned} source files; {len(missing)} not in the font: {''.join(missing)}")

for name, weight in WEIGHTS.items():
    opts = subset.Options()
    opts.flavor = "woff2"
    opts.hinting = False
    opts.layout_features = ["kern", "ccmp", "locl", "tnum", "pnum", "palt", "vert", "vrt2", "calt", "liga"]
    opts.name_IDs = [0, 1, 2, 3, 4, 5, 6, 8, 9, 11, 13, 14, 16, 17]
    opts.notdef_outline = True
    opts.glyph_names = False
    font = subset.load_font(str(src_dir / f"ResourceHanRoundedCN-{name}.ttf"), opts)
    sub = subset.Subsetter(opts)
    sub.populate(unicodes=[ord(c) for c in chars])
    sub.subset(font)
    for d in out_dirs:
        d.mkdir(parents=True, exist_ok=True)
        target = d / f"ResourceHanRounded-{name}.woff2"
        subset.save_font(font, str(target), opts)
    print(f"{target.name}  weight {weight}  {target.stat().st_size / 1024:.0f} KB  {len(font.getGlyphOrder())} glyphs")

# What went in, for the report: how many Han characters are from the sources only.
(here / "charset.txt").write_text("".join(sorted(chars)), encoding="utf-8")

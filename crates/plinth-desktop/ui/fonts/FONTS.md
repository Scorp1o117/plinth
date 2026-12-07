# Fonts

The UI font is **Resource Han Rounded CN 0.990**, a rounded derivative of Adobe's Source Han Sans (Latin from Source Sans). The
files here are subsets of it. Owner's decision, a deviation from DESIGN.md (SF Pro). Monospace (paths, hashes, code) is unchanged.

| | |
|---|---|
| Source | https://github.com/CyanoHao/Resource-Han-Rounded, release v0.990, asset `RHR-CN-0.990.7z` (38.5 MB, TrueType outlines, simplified-Chinese subset) |
| License | SIL Open Font License 1.1, see `OFL.txt` (copied from the project's `LICENSE.md`; the code in that repo is MIT, not shipped) |
| Copyright | © 2018-2022 Cyano Hao. Portions © 2014-2021 Adobe (http://www.adobe.com/), with Reserved Font Name "Source" |
| Files | `ResourceHanRounded-Regular.woff2` (400), `-Medium.woff2` (500), `-Bold.woff2` (700) |

## Reserved Font Name and the family name

The only Reserved Font Name is **"Source"** (Adobe's, from Source Han Sans). OFL clause 3 forbids a Modified Version from using
a Reserved Font Name as its primary font name. The subset keeps the upstream name **"Resource Han Rounded"**, which is
upstream's own name for the derivative and does not use "Source" as a name. Upstream already ships that name under the same
license, so it was kept and the files were not renamed. The subsets are Modified Versions (glyphs removed, hinting removed,
woff2); the copyright and license name records (name IDs 0, 13, 14) are kept inside each file and `OFL.txt` sits next to them
(clause 2). If anyone reads "Resource" as containing "Source" and wants zero risk, the fix is renaming the CSS family in
`fonts.css` and the name records in `design/fonts/subset.py`; nothing else depends on the name.

## Weights

The release ships ExtraLight, Light, Normal, Regular (400), Medium (500), Bold (700) and Heavy. It has no 600. The design uses
400 (body), 600 (buttons, item titles, eyebrows) and 700 (titles, badges, numbers). **600 is served by Medium (500)**, 700 and up
by Bold, 300 to 400 by Regular. See `fonts.css`. Tracking tokens were left alone.

## Subset

Built by `design/fonts/subset.py` (fontTools `pyftsubset` API, venv at `<toolchains>\fonttools-venv`, fonttools +
brotli). Characters, 4486 in total (3876 Han):

- Basic Latin, Latin-1, General Punctuation (U+2000-206F), CJK symbols and punctuation (U+3000-303F), full-width forms (U+FF00-FFEF).
- 3500 common characters (the 1988 现代汉语常用字表, which is what a plain 3500-character list gives) plus GB2312 level 1 (3755).
  The level-1 list of the 2013 通用规范汉字表 was not available as text, and this union should cover nearly all of it (not verified character by character).
- Every non-ASCII character found in `crates/plinth-desktop/ui`, `crates/plinth-desktop/src` (strings shown in the UI) and
  `design/mockups`. Only one Han character came from the sources alone. `design/fonts/charset.txt` lists the set.
- Layout features kept: kern, ccmp, locl, tnum, pnum, palt, vert, vrt2, calt, liga. Hinting removed. 4462 glyphs per file.

Sizes: Regular 631 KB, Medium 633 KB, Bold 645 KB (target 1.5 MB each). The full TTFs (13 MB each) are not in the repo.

Characters outside the subset (rare names in model cards or chat text) fall back through the font stack:
`"Resource Han Rounded", "Segoe UI Variable Text" / "Segoe UI Variable Display", "Segoe UI", "Microsoft YaHei UI", system-ui, sans-serif`
(`--font-text`, `--font-display` in `tokens.json`).

U+00B7 (middle dot) is excluded with `unicode-range`: the CJK glyph is full-width and looks like a bullet in "Qwen · 0.49B",
so the system font draws that separator.

## Rebuilding

```
# fonts: unpack RHR-CN-0.990.7z somewhere, put the 3500-character list next to it as c3500.txt
python design/fonts/subset.py <dir with ResourceHanRoundedCN-*.ttf> <dir with c3500.txt>
```

The script writes the same three files to `design/mockups/fonts` and `crates/plinth-desktop/ui/fonts` (each folder loads its own
copy). The brand PNGs (banner, lockups) are rendered by `design/brand/tools/render.ps1`, which inlines text SVGs into a page
with these `@font-face` rules, because an SVG loaded through `<img>` cannot use web fonts. The SVG files keep the font stack.

# The pictures in the README

```bash
cd docs/readme/source
npm install
node build.mjs
```

This redraws the banner, the buttons and the four animated pictures in `docs/readme/`. The script stops if an SVG is over 60 KB or if a character is missing from the font.

## Languages

English, Simplified Chinese, Traditional Chinese (`zh-TW`), Japanese (`ja`) and Korean (`ko`). The words are in `strings/<language>.json`: two banner lines, one button, and two labels in `check`. Long lines shrink to fit. The other pictures have no words and are shared.

English and Simplified Chinese use the app's own font. `fonts/` holds the TW, JP and KR editions of Resource Han Rounded, [release v0.990](https://github.com/CyanoHao/Resource-Han-Rounded/releases/tag/v0.990), cut down to the characters in these files. The build stops if a character is missing, so after changing words cut the font again from the full TTF:

```bash
uvx --from "fonttools[woff]" pyftsubset ResourceHanRoundedJP-Bold.ttf --flavor=woff2 \
  --text="$(cat strings/ja.json) Qwen3.8 27B, 15.4 GB" --output-file=fonts/ResourceHanRoundedJP-Bold.woff2
```

To add a language, add its strings file and font, `README.<language>.md`, and the link in the first line of every README. If the app has no screens in that language, use the English screenshots. `node build.mjs <strings folder> <output folder>` tries words out without touching the repository.

## Rules for the pictures

- GitHub shows an SVG through `<img>`: CSS animation works, scripts, web fonts and outside files do not. All text is outlines.
- The first frame, and the still picture for people who prefer reduced motion, must make sense on its own.
- The README is read at about 340 px wide on a phone, so text in a 1200-wide picture is at least 46 high.
- Screenshots are the app as it is: 2880 x 1800, WebP, only the corners are rounded.

# The pictures in the README

```bash
cd docs/readme/source
npm install
node build.mjs
```

This redraws the banner, the buttons and the four animated pictures in `docs/readme/`. The script stops if an SVG is over 60 KB or if a character is missing from the font.

## Add a language

Planned: Traditional Chinese (`zh-TW`), Japanese (`ja`), Korean (`ko`).

1. Copy `strings/en.json` to `strings/<language>.json` and translate it. That is all the text there is in the pictures: two banner lines, one button, and two labels in `check`. Long lines shrink to fit. The other pictures have no words and are shared.
2. The app's font covers English and Simplified Chinese. For the others add a font to that file, for example `"font": "../fonts/ResourceHanRoundedJP-{weight}.woff2"`. The path starts from the strings folder; `{weight}` becomes `Medium` and `Bold`. Resource Han Rounded has TW, JP and KR editions, [release v0.990](https://github.com/CyanoHao/Resource-Han-Rounded/releases/tag/v0.990), and the KR edition includes Hangul, so all five languages can share one typeface. Keep only the characters you need: `uvx --from "fonttools[woff]" pyftsubset <ttf> --text="..." --flavor=woff2`.
3. Try it without touching the repository: `node build.mjs <strings folder> <output folder>`.
4. Add `README.<language>.md` and its four screenshots, `chat`, `find`, `engines` and `monitor`. If the app has no screens in that language, use the English ones.
5. Only then add the language to the first line of every README.

## Rules for the pictures

- GitHub shows an SVG through `<img>`: CSS animation works, scripts, web fonts and outside files do not. All text is outlines.
- The first frame, and the still picture for people who prefer reduced motion, must make sense on its own.
- The README is read at about 340 px wide on a phone, so text in a 1200-wide picture is at least 46 high.
- Screenshots are the app as it is: 2880 x 1800, WebP, only the corners are rounded.

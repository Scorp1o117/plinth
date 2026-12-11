#!/usr/bin/env python3
from pathlib import Path
import base64

root = Path(__file__).resolve().parent
design = root.parents[1]
source = root / 'index.html'
target = root / 'plinth-ui-018-prototype.html'

html = source.read_text(encoding='utf-8')

def data_url(path: Path, mime: str) -> str:
    return 'data:' + mime + ';base64,' + base64.b64encode(path.read_bytes()).decode('ascii')

favicon = design / 'brand' / 'icons' / 'favicon.svg'
html = html.replace(
    '<link rel="icon" type="image/svg+xml" href="../../brand/icons/favicon.svg">',
    '<link rel="icon" type="image/svg+xml" href="' + data_url(favicon, 'image/svg+xml') + '">',
    1,
)

sheets = [
    ('../../tokens/tokens.css', design / 'tokens' / 'tokens.css'),
    ('../../mockups/fonts.css', design / 'mockups' / 'fonts.css'),
    ('../../mockups/app.css', design / 'mockups' / 'app.css'),
    ('prototype.css', root / 'prototype.css'),
]
for href, path in sheets:
    css = path.read_text(encoding='utf-8')
    if path.name == 'fonts.css':
        for weight in ['Regular', 'Medium', 'Bold']:
            font_path = design / 'mockups' / 'fonts' / ('ResourceHanRounded-' + weight + '.woff2')
            css = css.replace(
                'url("fonts/ResourceHanRounded-' + weight + '.woff2")',
                'url("' + data_url(font_path, 'font/woff2') + '")',
            )
    tag = '<link rel="stylesheet" href="' + href + '">'
    if tag not in html:
        raise SystemExit('missing stylesheet tag: ' + href)
    html = html.replace(tag, '<style data-source="' + href + '">\n' + css.rstrip() + '\n</style>', 1)

script_tag = '<script src="prototype.js"></script>'
script = (root / 'prototype.js').read_text(encoding='utf-8')
if script_tag not in html:
    raise SystemExit('missing prototype script tag')
html = html.replace(script_tag, '<script data-source="prototype.js">\n' + script.rstrip() + '\n</script>', 1)

target.write_text(html, encoding='utf-8', newline='\n')
print(f'wrote {target.name}: {len(html.encode("utf-8"))} bytes')

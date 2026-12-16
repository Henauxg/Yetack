#!/usr/bin/env python3
"""Inlines src/base.css, r2.css, icons.json, lib.js and one page's script into each page, which
gives the self-contained HTML files next to this script."""
import json
from pathlib import Path

here = Path(__file__).resolve().parent
src = here / "src"
read = lambda n: (src / n).read_text()
for page in [src / "common-screens.js", *sorted(src.glob("nav-*.js")), *sorted(src.glob("buttons-*.js"))]:
    html = (
        '<!doctype html>\n<html lang="en"><head><meta charset="utf-8">'
        f"<title>Yetack for Android: {page.stem}</title>\n<style>\n{read('base.css')}\n{read('r2.css')}\n{read('r3.css')}\n</style></head>\n"
        f"<body>\n<script>\nconst ICONS = {read('icons.json')};\nconst R2CSS = {json.dumps(read('base.css') + read('r2.css')) if page.stem.startswith('buttons') else 'null'}, R3CSS = {json.dumps(read('base.css') + read('r2.css') + read('r3.css')) if page.stem.startswith('buttons') else 'null'};\n{read('lib.js')}\n{page.read_text()}\n</script>\n</body></html>\n"
    )
    (here / f"{page.stem}.html").write_text(html)
    print("built", page.stem)


# index.html: every page and every frame, from the frames folder.
import html as h
pages = [("nav-4-focus", "Navigation 4: focus"), ("common-screens", "Common screens")]
out = ['<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width"><title>Yetack for Android, round 3</title><style>body{margin:0;padding:24px;background:#131313;color:#e0e0e0;font:15px/1.5 system-ui,sans-serif}a{color:#9ccfd8}h1{font-size:22px}h2{font-size:17px;margin-top:32px}table{border-collapse:collapse}td,th{border-bottom:1px solid #2e2e2e;padding:7px 14px 7px 0;text-align:left;vertical-align:top}.f{display:flex;flex-wrap:wrap;gap:14px}.f a{width:150px;font-size:12.5px;text-decoration:none}.f img{width:150px;display:block;border-radius:8px}</style></head><body><h1>Yetack for Android, mockups, round 3</h1>']
out.append('<p>The taps and chat heights are in <a href="frames/nav-4-focus-17-taps.png">navigation 4, frame 17</a>. Touch areas under 48 px: <a href="touch-common-screens.txt">common screens</a>, <a href="touch-nav-4-focus.txt">navigation 4</a>.</p><h2>Buttons, before and after</h2><p><a href="buttons-before-after.html">HTML</a>, <a href="buttons-before-after.png">PNG</a></p>')
for stem, title in pages:
    parts = "".join(f', <a href="{p.name}">part {k}</a>' for k, p in enumerate(sorted(here.glob(f"{stem}-part*.png")), 1))
    out.append(f'<h2>{title}</h2><p><a href="{stem}.html">HTML</a>, <a href="{stem}.png">overview PNG</a>{parts}</p><div class="f">' + "".join(f'<a href="frames/{p.name}"><img src="frames/{p.name}" alt="">{p.stem[len(stem) + 1:]}</a>' for p in sorted((here / "frames").glob(f"{stem}-*.png"))) + "</div>")
(here / "index.html").write_text("\n".join(out) + "</body></html>\n")
print("built index")

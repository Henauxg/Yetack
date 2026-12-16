#!/usr/bin/env python3
"""Screenshots the pages next to this script with WebKitGTK under Xvfb and ImageMagick's `import`.

python3 shoot.py overview [page ...]   <page>.png at 1x, rows of four phones, and touch-<page>.txt: the
                                       controls whose touch area stays under 48 px, and the problems
python3 shoot.py frames [page ...]     frames/<page>-<n>-<name>.png at 2x, one per phone"""
import os
import subprocess
import sys
import time
from pathlib import Path

here = Path(__file__).resolve().parent
kind = sys.argv[1]
pages = sys.argv[2:] or [p.stem for p in sorted(here.glob("*.html")) if p.stem not in ("index", *(("buttons-before-after",) if kind == "frames" else ()))]
SIZE = (1800, 17600) if kind == "overview" else (2000, 2400)
display = 140
while Path(f"/tmp/.X{display}-lock").exists():
    display += 1
xvfb = subprocess.Popen(
    ["Xvfb", f":{display}", "-screen", "0", f"{SIZE[0]}x{SIZE[1]}x24", "-nolisten", "tcp"],
    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
)
os.environ.update(DISPLAY=f":{display}", GDK_BACKEND="x11", GDK_SCALE="1" if kind == "overview" else "2",
                  WEBKIT_DISABLE_COMPOSITING_MODE="1")
time.sleep(1.5)
import gi  # noqa: E402

gi.require_version("Gtk", "3.0")
gi.require_version("WebKit2", "4.1")
from gi.repository import GLib, Gtk, WebKit2  # noqa: E402

scale = int(os.environ["GDK_SCALE"])
win = Gtk.Window()
win.set_decorated(False)
win.move(0, 0)
view = WebKit2.WebView()
win.add(view)
win.resize(SIZE[0] // scale, SIZE[1] // scale)
win.show_all()
loop = GLib.MainLoop()


def wait(ms):
    GLib.timeout_add(ms, loop.quit)
    loop.run()


def js(code):
    box = []

    def done(v, res):
        try:
            box.append(v.evaluate_javascript_finish(res).to_string())
        except GLib.Error as error:
            box.append("JS ERROR " + error.message)
        loop.quit()

    view.evaluate_javascript(code, -1, None, None, None, done)
    loop.run()
    return box[0]


def grab(size, out):
    w, h = (int(x) * scale for x in size.split("x"))
    assert w <= SIZE[0] and h <= SIZE[1], f"{out.name} is {w}x{h}, larger than the screen"
    subprocess.run(["import", "-window", "root", "-crop", f"{w}x{h}+0+0", "+repage", str(out)], check=True)


try:
    for page in pages:
        view.load_uri((here / f"{page}.html").as_uri())
        wait(2500)
        if kind == "overview":
            print(page, js("FRAMES.length + ' frames'"))
            report = js("lint()")
            print(report)
            (here / f"touch-{page}.txt").write_text(report + "\n")
            print("tree rows in full view:", js("[...document.querySelectorAll('.frame')].filter(f => f.querySelector('.tree-row')).map(f => { const b = f.querySelector('.tree-row').closest('.page-scroll').getBoundingClientRect(); const r = [...f.querySelectorAll('.tree-row')].filter(e => e.getBoundingClientRect().bottom <= b.bottom + 0.5); return f.dataset.n + ' ' + f.dataset.name + ' ' + r.length + ' of ' + f.querySelectorAll('.tree-row').length + ' (room for ' + (b.height / r[0].getBoundingClientRect().height).toFixed(1) + ')'; }).join(', ')"))
            print("chat and dock heights, CSS px:", js("[...document.querySelectorAll('.frame')].filter(f => f.querySelector('.chat-scroll') && location.href.includes('nav-')).map(f => f.dataset.name + ' ' + [...f.querySelectorAll('.chat-scroll,.term.fill')].map(e => Math.round(e.getBoundingClientRect().height)).join('/')).join(', ')"))
            grab(js("Math.ceil(Math.max(...[...document.querySelectorAll('.grid')].map(g => g.getBoundingClientRect().right)) + 28) + 'x' + Math.ceil(document.body.getBoundingClientRect().height)"), here / f"{page}.png")
            # One PNG per section of the long page: the whole is over 16,000 px tall.
            tops = js("[...document.querySelectorAll('h2.sec')].map(h => Math.floor(h.getBoundingClientRect().top)).join(' ')").split()
            if len(tops) > 2:
                ends = [*map(int, tops[1:]), int(js("Math.ceil(document.body.getBoundingClientRect().height)"))]
                for k, (a, b) in enumerate(zip(map(int, tops), ends), 1):
                    subprocess.run(["convert", str(here / f"{page}.png"), "-crop", f"1800x{b - a}+0+{a}", "+repage", str(here / f"{page}-part{k}.png")], check=True)
        else:
            for n, name in enumerate(js("FRAMES.join(' ')").split(" "), 1):
                size = js(f"solo({n})")
                wait(350)
                grab(size, here / "frames" / f"{page}-{n:02}-{name}.png")
            print(page, n, "frames")
finally:
    xvfb.terminate()

# Issue #23: the "continue download" confirm at a small window

Screenshots from `crates/plinth-desktop/tools/dialog-harness`: headless Edge on this machine, the app's own
`ui/vendor/mockup.css` and `ui/css/desktop.css`, and the dialog markup copied out of `ui/index.html`.

The app's window is 1280x800 CSS pixels and its minimum is 1024x700 (`tauri.conf.json`, device-independent pixels, so no
scaling factor changes those numbers). What scaling changes is how much desktop those pixels get: a 1920x1080 screen at
200% is a 960x540 desktop, so the window no longer fits and a maximized window leaves 960x540 CSS pixels. The harness
sets exactly that CSS viewport and the same device pixel ratio, at 100, 150 and 200% and at the window's minimum.

| File | What it shows |
| --- | --- |
| `01-before-dlg-big-200-max-1080p.png` | Before, 960x540 CSS (1920x1080 at 200%, window maximized). The dialog is taller than the window, so it opens scrolled to the focused Cancel button: no title, no sizes above the write size, no sign that anything is above, and only a 4px scrollbar as the hint. |
| `02-after-dlg-big-200-max-1080p.png` | After, same viewport: the title is at the top, the footer buttons are on screen, and the sizes and the path scroll behind them. |
| `03-after-dlg-confirm-200-max-1080p.png` | After, the shorter guard confirm at the same viewport, with a long path and a URL wrapping inside the dialog instead of widening it. |
| `04-before-dlg-model-100-normal.png` | Before, 1280x800 CSS (100%): the wide file chooser put its footer buttons below the bottom of the window even at 100%, with nine files listed. |
| `05-after-dlg-model-100-normal.png` | After, same: the title, the list and the footer are all on screen and only the list scrolls. |
| `06-after-dlg-big-100-normal.png` | After, the confirm at 1280x800 CSS (100%), the size most people see: unchanged from before, because none of the new bounds trigger there. |

Not proven here: WebView2 is not headed Edge, so a WebView2-only rendering difference would not appear; the harness draws
the dialogs over a static shell, without CSP and without Tauri IPC; and it cannot show what the app's window does on a
machine where the window itself is larger than the screen (that is a `tauri.conf.json` size question, not CSS).

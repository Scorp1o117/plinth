# Dialog harness (issue #23)

Renders the real dialogs of `ui/index.html` with the real `ui/vendor/mockup.css` and `ui/css/desktop.css` in a headless
Edge, at the CSS viewport the app's window leaves at 100, 150 and 200% Windows display scaling and at its 1024x700
minimum, and checks that each dialog box, its title and its footer buttons stay on screen and that nothing makes it
scroll sideways.

It is the same CSS and the same device pixel ratio a Tauri/WebView2 window would use, without the window: no
`plinth-desktop.exe`, no build, no data folder is touched.

```powershell
cd crates\plinth-desktop
node --test tools/test-dialog-bounds.mjs            # the CSS invariants, no browser
node tools\dialog-harness\measure.mjs               # the rendered proof, needs Edge
```

`measure.mjs` builds the page itself (`build.mjs`) into `%TEMP%\plinth-dialog-harness`, drives the Edge on this machine
(`C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe`) over the DevTools protocol, and writes a PNG per case
plus `measure.json` into that folder. `HARNESS_DIR` moves the output, `PLINTH_EDGE` picks another Edge, `HARNESS_PORT`
another debug port. Exit code 1 means at least one case failed.

What it cannot prove: WebView2 is not Chromium-headed-Edge, so a WebView2-only rendering difference would not show here;
the harness page has no CSP and no Tauri IPC, so it draws the dialogs over a static shell; and it cannot tell what the
app's *window* does when the window itself is larger than the screen (that is a `tauri.conf.json` size question, not CSS).

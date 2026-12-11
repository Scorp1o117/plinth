# plinth-desktop

Tauri 2 shell for Plinth. The UI is plain HTML, CSS and ES modules in `ui/` (no framework, no bundler, no
runtime dependencies) in the Basalt Period style. All colours, sizes, radii and motion come from
`design/tokens`.

The Rust side has two backends behind the same commands (`docs/adr/0002-release-architecture.md`):

- **Real (default, and the only one in release builds)**, `src/real/`: settings, hardware, library, imports and
  downloads from `plinth-runtime`; search, probing, compatibility verdicts and the starter catalog from `plinth-hub`;
  llama.cpp, the supervisor and the gateway from `plinth-engines`. The gateway runs inside the app process on
  `127.0.0.1:<gateway_port>` (17870), and the in-app chat goes through it like any other client.
- **Mock**, behind the cargo feature `mock-backend` (`src/{mock,cmds,catalog,run,gateway}.rs`): fixtures shaped like
  the real crates, for UI work and the `tools/` walkthrough scripts that need predictable data
  (`cargo build -p plinth-desktop --features "custom-protocol mock-backend"`). The UI shows an "演示后端" chip then.

## Build and run (Windows)

```powershell
. .\crates\plinth-desktop\scripts-env.ps1      # puts this machine's Rust/MSVC/SDK on PATH (see the file)
cargo build -p plinth-desktop --features custom-protocol   # debug build with the UI embedded, real backend
.\target\debug\plinth-desktop.exe

# Tauri CLI (installed locally, 17 MB):
cd crates\plinth-desktop; npm install
npx tauri build --debug --no-bundle             # target\debug\plinth-desktop.exe
npx tauri build --debug                         # + target\debug\bundle\nsis\Plinth_0.1.9_x64-setup.exe
```

On a machine without the project-local MSVC/SDK root (the maintainers' portable toolchain), `scripts-env.ps1` says so
on one line and uses the cargo, Visual Studio and Windows SDK already on PATH, so these commands also work with a normal
Rust and Build Tools install.

`build.rs` copies the shared design assets into `ui/vendor/` (git-ignored): `tokens.css`, the icon sprite, the
brand marks, and `design/mockups/app.css` as `mockup.css`. The single sources stay in `design/`.
The sprite is loaded as an external file, so `build.rs` also gives its knock-out strokes
`stroke="var(--icon-knock, currentColor)"` (the page stylesheet cannot reach inside an external SVG).
The UI is embedded at build time: rebuild after editing `ui/`.

### Where things live

| Thing | Where |
| --- | --- |
| Runtime settings (library roots, active library, endpoints, proxy, token, gateway port, conversion memory ceilings, engine ready timeout) | `<data dir>\settings.json`, owned by `plinth-runtime` |
| Desktop-only preferences (theme, tutorial progress, current model, saved parameter sets) | `<data dir>\desktop-ui.json` |
| The window size the person left, to come back at | `<data dir>\desktop-window.json` |
| Refreshed model catalog | `<data dir>\catalog.json` (the committed `plinth-hub/data/catalog.json` is compiled in for offline starters) |
| Models, engines, downloads, store | the active library (`Library` layout of `plinth-runtime`) |

`<data dir>\migration-progress.json` and `<data dir>\backup-0.3\` (with `MANIFEST.json`) belong to the first-start migration from the 0.3.x prototype: the backup is built in `backup-0.3.tmp`, checked against the manifest and renamed; each part (backup, settings, every model folder) has its own state, and a failed part is retried at the next start.

`<data dir>` is `%APPDATA%\Plinth`, or `PLINTH_DATA_DIR`. Tests always set it, and point `active_library` at a
throw-away folder. `PLINTH_ENGINE_SCAN` (folders separated by `;`) lists places where a llama.cpp build already
lives; the engine step hardlinks a matching build from there (read-only) instead of downloading one.

The scripts in `tools/` keep scratch output, test libraries and prepared engine or model folders under one work folder, `PLINTH_WORK` (default: the folder that holds this checkout; see `tools/workdir.mjs`). Output goes to `<work>/tmp` unless `PLINTH_PROOF_DIR` says otherwise.

### Window size

Sizes in `tauri.conf.json` are logical (CSS) pixels, and Windows display scaling multiplies them, so a fixed `1280x800`
window with a `1024x700` minimum is both larger than the desktop on a 1080p screen at 150% and unable to be dragged small
enough at 200% (issue #27). The sizes in the config are therefore only a conservative fallback for the case where the
platform names no monitor; the real ones come from the monitor's work area, in `setup`, before the window is shown:

- **First start**: 90% of the work area (minus the title bar and frame), clamped to 720x400 (the smallest layout that fits a
  1366x768 laptop at 150%, whose work area is 910x464) and to 1600x1000. It is centred in the work area, or maximized if that
  is how it was left.
- **Minimum**: 720x400, or the whole usable work area when the screen is smaller than that, so the window can always be
  dragged to see the bottom of a dialog. Set with `set_min_size` at every start, so a scaling change never leaves a minimum
  taller than the screen.
- **Remembered**: the inner size the person left, in `<data dir>\desktop-window.json`, clamped on the next start to the work
  area in front of it and to the minimum. A new scaling or a smaller screen shrinks it instead of putting it off the screen. A
  maximized window remembers the flag and the size it had unmaximized, never the work area it reports while maximized.

The rules are in `src/window_fit.rs` (no display, unit-tested: 1080p at 150%/200%, 1366x768 at 150%, 4K at 100%, a work area
smaller than the minimum, a remembered size from a bigger screen); `src/real/window.rs` reads the monitor and writes the file.
`tools/proof-window.mjs` runs the real app and checks the same promises against the monitor it starts on, at whatever
scaling the PC has: run it on a 150% and a 200% screen for the real check.

## Routes and tabs

The address is `#/<view>` or `#/<view>/<tab>`; `ui/js/routes.js` holds the list. The rail has seven views, and four former pages are now tabs of another view:

| View | Tabs |
|---|---|
| `workspace` 工作台 | `overview` 概览, `tuning` 参数 (launch options of the current model) |
| `models` 模型 | `find` 找模型, `downloaded` 已下载 (the former Files, Library page) |
| `monitor` 监控 | `live` 实时, `hist` 历史请求, `logs` 日志 |
| `help` 帮助与反馈 | `help` 帮助, `feedback` 反馈 |

The old addresses `#/tuning`, `#/assets`, `#/logs` and `#/feedback` are rewritten to the new ones (`history.replaceState`, so Back does not return to the old address). Each tab still renders through its former screen module (`tuning.js`, `assets.js`, `logs.js`, `feedback.js`); `tabBar(view)` in `util.js` draws the tab strip. The 参数 tab keeps a line in its 运行选项 card where a list of saved launch profiles per model goes once the backend has that API (item 130); nothing is drawn for it until then.
## Screens

| Screen | What it does |
| --- | --- |
| 工作台 | Current model and engine, start/stop, VRAM and RAM rings, dedup saving, gateway address. Model-aware, not tied to one model. |
| 模型 | Discover: search any Hugging Face repo or paste a link, starter picks by VRAM tier (4 / 8 / 12 / 16 / 24 GB), trending and most downloaded, folder import ("我已有模型文件"). Each card: plain verdict (能流畅运行 / 能运行但会慢一些 / 显存不够 / 暂不支持), estimated VRAM and disk, engine, verified or not, and a file (quant) picker with a recommended file. |
| 准备 | Plan, then check → download or reuse → convert → start, with progress, pause, cancel, mirror fail-over. A plan that does not fit the disk disables the buttons and offers "换个存放位置" and "选更小的文件". |
| 对话 | Streaming chat test page with tok/s and VRAM. |
| 参数 | Context, GPU layers, cache precision, flash attention, batch, threads, with a VRAM estimate and the exact command line. |
| 资产 | Library with reuse and hard-link saving. |
| 监控 | Two tabs. Live: model state pill (loading / ready / generating / idle / error), prefill and decode tok/s (latest and the average of the last 20), time to first token, context used vs max, and VRAM, RAM, GPU use, temperature and power with a 15-minute sparkline each. History: request table (time, client, local or other device, model, engine, tokens, TTFT, speeds, duration, result), 1 h / 24 h / 7 d / 30 d and per-model filters, requests, tokens and average-speed charts, CSV export through a save dialog. Charts are SVG drawn in `ui/js/charts.js`. The page updates once per sample and not while the window is hidden. A live strip on the 工作台 slab and the top status pill show VRAM and decode speed while generating and link here. |
| 日志 | Log with level filter, settings (mirrors, proxy, port, theme). |
| 设置 → 网络 | Remote access: a switch (off by default) with a plain-words confirm, LAN addresses with copy buttons, the access key (hidden, copy, regenerate with confirm), Windows firewall status and a button that runs the 
etsh rule elevated after its own confirm (UAC is the second one), a separate remote-management switch with its own key and a stronger warning, and a note that LAN traffic is not encrypted. Turning it on or off moves the same gateway to the new address with Gateway::rebind: a running model keeps running and the dialog says so. Only when the rebind fails and no model is running does 
emote.rs fall back to rebuilding the gateway; with a model running it reports a plain error and stops nothing. Under the switch one line says it is for a trusted LAN and that internet access needs a reverse proxy with HTTPS, never a raw port forward. The chat-app guides show the LAN address and key when it is on. |
| 帮助 | Glossary (26 terms), FAQ (8), replay or resume the tutorial. A "这是什么？" link sits next to every technical word in the app. |
| 新手教程 | Welcome, hardware check, pick a model (recommended, import or search), storage with free space, one-click prepare and start with each step explained, chat in the app, connect chat apps (Cherry Studio, Chatbox, Open WebUI, VS Code Continue/Cline, Claude Code through the Anthropic path). Skippable (Esc or 稍后再说), resumable (kept in settings, offered in 帮助), keyboard operable. |

Windows: native title bar, tray icon (`icons/tray-idle.png` with an outlined base, `icons/tray-running.png` with a
solid base, switched on instance state), app icon from `design/brand/ico`.

Errors say what happened, why, and give the button for the next step (`errorBlock` in `ui/js/util.js`).

## Security

CSP: `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self';
connect-src ipc: http://ipc.localhost; base-uri 'none'; form-action 'none'; frame-ancestors 'none'`.
No remote content, no inline script or style (CSS variables are set through CSSOM). The capability file grants
`core:default` only. The folder picker runs in Rust (`pick_folder`), so the webview needs no dialog permission.
The gateway listens on 127.0.0.1 only. The Hugging Face token is never logged or returned to the UI
(`settings_get` only says whether one is set). The field is in 设置 › 网络 (“Hugging Face 访问令牌”): a masked input with a show/hide eye for what is being typed, then dots with 更换 and 清除 once saved. It goes through `settings_set` (`hf_token`), is kept in Windows Credential Manager (entry `Plinth/secret/hf_token`; the remote access and management keys are `Plinth/secret/remote_access_key` and `Plinth/secret/remote_management_key`), not in `settings.json`. A token that an earlier build left in `settings.json` is moved on the first start (set, read back, then removed from the file); if the move fails it stays where it was and a log line says so. The token and the keys are never written to `desktop-ui.json` or the log, and the diagnostics zip removes every configured secret by value and shows `<redacted>` where one is set. A throw-away profile (`PLINTH_DATA_DIR` set, `PLINTH_CRED_TARGET` not set) keeps them in its own files, so tests never touch the real entries; `PLINTH_CRED_TARGET` replaces the `Plinth` prefix. `node tools/proof-token.mjs` checks all of this on the real backend, including the move out of an old `settings.json`.

Diagnostics and issue reports: the diagnostics zip leaves out the engine's raw log unless "include the engine log" is ticked in Settings, redacts before it truncates, replaces the profile folder (`%USERPROFILE%`, `%LOCALAPPDATA%`, `%APPDATA%`, `%TEMP%`) with markers, and lists only ts, method, path, status, ms, stream, bytes_out and client_aborted from the access log (the README inside the zip is generated from the same list). The prefilled GitHub issue is built from a fixed list of fields (title, version, hardware summary, failed step, the last 20 warning and error lines, which the user can switch off), shown in a preview dialog, and the browser opens only for the preview that was shown (`issue_open` with its `preview_id`).

## Real backend

Commands (`src/real/cmds.rs`): `hardware_profile`, `hub_search`, `hub_probe`, `hub_compat`, `catalog_starters`,
`catalog_refresh`, `library_list`, `library_import_folder`, `pick_folder`, `download_start`, `download_pause`,
`download_cancel`, `task_active` (the prepare and download runs still going, for a page that reloaded; issue #130), `engine_list`, `engine_install`, `prepare_plan`, `prepare_run`, `instance_start`, `instance_stop`,
`instance_status`, `gateway_status`, `settings_get`, `settings_set`, `logs_tail`, `chat_send`, `chat_cancel`,
and for the 0.1.9 instance definitions (`docs/instances-v1.md`; `src/real/instances.rs`): `instances_list`,
`instance_create`, `instance_remove`, `instances_start`, `instances_stop`, `instances_restart`, `instance_logs`,
`quit_app`, and for the monitor and remote access (`src/real/monitor.rs`, `remote.rs`): `metrics_snapshot`, `metrics_history`, `metrics_export_csv`, `remote_status`, `remote_keys`, `remote_enable`, `remote_disable`, `remote_management`, `remote_regenerate`, `firewall_check`, `firewall_open`. Events: `task://progress` (kinds `prepare`, `engine`, `import`), `instance://state`, `log://line`,
`chat://delta`, `metrics://sample` (not sent while the window is hidden or minimised), `metrics://state`, `metrics://request`. Keys are returned only by `remote_keys`; they are not in `settings_get`, logs, or the diagnostics zip. Every command takes one `req` object (`invoke(cmd, { req })`).

| Module | Job |
| --- | --- |
| `state.rs` | `App` state, the instance the UI sees, log ring buffer, gateway start (a busy port is reported, not fatal), the 0.1.9 instance host of the chosen library |
| `instances.rs` | the 0.1.9 instance host: `<library>/instances` definitions, the eager 0.1.x migration (backup first, `default` only when nothing exists), the registry that owns the instance processes, and the commands the instances screen calls |
| `hubmap.rs` | probe/catalog results to the UI card shape; Chinese verdict texts; 15 min probe cache; offline fallback to the bundled catalog |
| `prepare.rs` | plan (live probe: exact files, sizes, SHA-256, reuse) and run (check, engine, download with pause/cancel, launch) |
| `engine.rs` | llama.cpp build (installed, hardlinked from `PLINTH_ENGINE_SCAN`, or the pinned download), `EngineHost`, start/stop, crash watcher, quit |
| `library.rs` | listing, folder import with progress, `local/<folder>` cards for imported files |
| `chat.rs` | streaming chat through the gateway like any other client, but each request carries a per-request local proof signed with this Windows user's local token and **no access key**; with no local token nothing is sent at all (the connection is not even opened). The reply length and the thinking switch are settings (`chat.max_tokens`, `chat.thinking`), and a model's thinking streams as its own quiet text above the answer |
| `monitor.rs` | metrics snapshot, history, CSV export (`PLINTH_EXPORT_PATH=<file>` skips the save dialog, for scripted proofs), the event pump |
| `remote.rs` | remote access: keys, gateway rebind, management API, firewall check and elevated rule |
| `errors.rs` | backend errors to `{what, why, next:[{label, action}]}` (task events, chat) or one plain sentence (command errors) |

Behaviour worth knowing:

- The instance host (`instances.rs`) is built with the engine host of a library: the definitions, the eager migration
  (§6.3) and the registry. The lifecycle commands carry the plural prefix (`instances_start|stop|restart`) because the
  0.1.7 workspace above owns `instance_start` and `instance_stop`, and a Tauri command name is one global string. Its
  `instances_list` answer carries `routing: {enabled, source}`, and `enabled` is **false** in this release: the gateway
  keeps serving the 0.1.7 single-model flow (`/v1/models`, `/models/load`, `/stop`) because it is the workspace start,
  not the registry, that publishes the model the app's own chat reaches — an attached registry would replace that route
  (§4.1) and answer `503 instance_not_running`. `source` names the switch that decided it (`desktop`, this host's
  default, or `cli`, the `PLINTH_INSTANCE_ROUTING` spelling) so a proof run is not reported as the app's own choice. The
  instances screen turns the switch on (`instances::host_instance_routing`, or `PLINTH_INSTANCE_ROUTING=1` for a proof)
  once the workspace start itself goes through the registry; with it off the screen tells the truth instead of implying
  the unified `/v1` address routes the aliases: each instance is reached on its own port for now, and `/i/<alias>/v1` on
  the gateway arrives with the slice that moves the workspace start onto the registry.

- Closing the window hides it; the tray keeps the app and a running model alive. The tray's 退出 (and `quit_app`)
  stops the instance, closes the gateway, then exits. The tray icon follows `instance://state` (running = solid base).
- `engine.rs` polls the supervisor every 1.5 s to notice a dead engine and push `instance://state` with
  `state: "error"`. TODO: switch to the supervisor push events of `plinth-engines` commit 2a0133a once it is on main.
- The adapter of `plinth-engines` owns a blocking HTTP client, so it is only built and used inside `spawn_blocking`
  (calling it on an async thread hangs).
- Only llama.cpp is implemented in `plinth-engines` on main. Strata, PolyStrata and Basalt show as "not in this
  version" and cannot be installed or selected.
- `hub_search` with free text asks the Hub list API (`filter=gguf`), probes the first hits and ranks them;
  offline it searches the bundled catalog. A repo id or link is probed directly. `local/<folder>` is an imported folder.
- Imported folders are linked into `models/local/<folder>/imported` (hardlinks on the same volume, referenced in
  place otherwise). The Hub guess (`guess_repo`) is only shown; the files are used as imported, never re-downloaded.
- File, download and disk sizes are decimal GB (as on the Hub and in the volume list); memory and VRAM are GiB.
- The `mock_fail` demo switches exist only with `mock-backend`.

## Checks

```powershell
node design\mockups\tools\check-tokens.mjs     # also scans crates/plinth-desktop/ui (no hard-coded colour, size, radius, duration)
cargo test --workspace
```

`tools/` drives the real app through the WebView2 debug port. `playwright-core` comes from `design/mockups`
(`npm i` there) or from the folder of `PLINTH_PLAYWRIGHT_FROM` (path of a `package.json` next to a `node_modules`).

| Script | Backend | Purpose |
| --- | --- | --- |
| `drive.mjs` | any | Starts the exe with a throw-away data dir and attaches. |
| `real-proof-a.mjs` | real | Tutorial end to end on a fresh test profile and library: search, real download (about 0.65 GB), engine linked from `PLINTH_ENGINE_SCAN`, start, chat in the app, then an OpenAI request with `curl` from outside. Screenshots in `screenshots/real/a-*.png`. |
| `real-proof-b.mjs` | real | "我已有模型文件": import a folder by hardlinks, start it, one chat, stop. Refuses to run if the plan would download. `screenshots/real/b-*.png`. |
| `real-lifecycle.mjs` | real | Close keeps the app, killed engine pushes the error state, restart recovers, quit frees the port, busy gateway port, dead proxy. |
| `smoke-real.mjs` | real | Hardware, gateway, settings, engines, starters through `invoke`. |
| `proof-update.mjs` | real | Self-update against a local static server: nothing newer, a package changed after signing, a package signed with another key (both rejected), "only remind", "auto download, install on next start", and the restart that runs the (stand-in) installer. Needs the build from `tools/update-test/build-test-exe.ps1` (test public key compiled in via `TAURI_CONFIG`) and `tools/update-test/prepare.ps1`. The signing keys live in `<workspace>\keys-test`, outside the repo. |
| `proof-engupd.mjs` | real | Engine updates in Settings against a local fake GitHub (`crates/plinth-engines/examples/fake_github.rs`) and a fake llama-server: check (installed and latest build, size, checksum source, other engines check-only with the reason), update with a running model (stages, start-up test with the user's model, model restarted), go back to the previous build, automatic rollback (`rolled_back`, `old_build_restarted`), a build that fails the start-up test, a damaged download, a checksum that cannot be verified (no button), English text. 29 checks, screenshots in `screenshots/engupd/`. Needs `cargo build -p plinth-engines --examples` and a debug build with `--features custom-protocol` (the test switch `PLINTH_TEST_GITHUB` exists in debug builds only). |
| `proof-feedback.mjs` | real | Feedback page, Star through the device flow, prefilled issue URL (short and over the length limit, only warnings and errors, preview before the browser opens), diagnostics zip redaction, "report this problem" button. Talks to `tools/update-test/fake-github.mjs` only; the browser is replaced by `PLINTH_OPEN_LOG`; the token goes to a test Credential Manager entry (`PLINTH_CRED_TARGET`) that is deleted afterwards. |
| `proof-q4.mjs` | real | `cancel strata\|basalt`: prepare on an empty library, confirm dialog with the exact size, the 5 GB budget stops the conversion before it writes. `start strata-native\|strata\|polystrata`: start from adopted artifacts and send one chat. Always with `PLINTH_MAX_NEW_BYTES=5000000000`. Loads Qwen4-35B-A3B: never run it while a build runs. Library setup is `tools/q4-lib.ps1` (hardlinks only). |
| `proof-hubfeatures.mjs` | real | The llama.cpp hub features (release plan item 10) with Qwen3-0.6B and granite-350m: saved launch profiles (create, duplicate and empty-name errors, default, rename, launch), the speed test (progress, cancel, result, records, two option sets side by side), live decode speed, cancelled and error history rows, remote on and off with the same model process (rebind), auto-load (per-model switch, request to a stopped model, origin badge, no unloading of a running model, settings fields), vision setting and the mmproj line in the memory estimate (fake clip projector, never launched), loading bar with its estimate label, and the feedback page fixes. Also: the fit verdict in Chinese with the engine's English text behind 详情, the save bar at 1280x800 and 1280x720 (opaque, nothing under or cut), and a scan of the rendered text of every audited screen and confirm dialog for a sentence-final 。 (check-stops cannot see runtime-built strings). 90 checks, row audits on every page, light and dark 1280x800 in `screenshots/hubfeatures/` and the result list in `proof-hubfeatures.txt`. Library `hub-test-library` from `monitor-lib.ps1` (hardlinks) plus one folder with a 24 MB fake projector. Refuses to start below 8 GB free RAM or while a cargo build runs. |
| `proof-monitor.mjs` | real | Monitor page and remote access with a small model (default Qwen3-0.6B, or `granite`): live numbers, state pill, slab strip, history and filters, CSV, idle CPU of the page, no samples while minimised (`winstate.ps1`), remote on with a request to the LAN address (200 with the key, 401 without), management key, regenerate, no keys in settings or the diagnostics zip, the firewall button only up to its confirm. Light and dark screenshots in `screenshots/monitor/`. Library from `monitor-lib.ps1` (hardlinks only). Refuses to start below 8 GB free RAM or while a cargo build runs. |
| `proof-ram.mjs` | real | PolyStrata needs about 12 GB of free RAM: a ballast process takes RAM until about 9 GB are free (never below 6 GB), then the UI must show the need, switch the engine row and the start button off, refuse `instance_start` with a plain sentence and start no engine process; with the ballast gone the plan is ok again. The model is never loaded. Needs 12.5 GB free to begin. |
| `shoot-pills.mjs` | mock | Light and dark 1280x800 screenshots of every screen that carries badges (workspace, models, prepare, settings, workspace/tuning, models/downloaded, monitor/logs). Build with `--features "custom-protocol mock-backend"` first. |
| `proof-token.mjs` | real | The Hugging Face token field: type, eye, save, clear; then that the token is in a test Credential Manager entry and not in `settings.json`, `settings_get`, the page, `desktop-ui.json`, the log or the diagnostics zip; and that a token left in an old `settings.json` is moved on start. Throw-away data dir, nothing is sent anywhere. Screenshots in `screenshots/token/`. |
| `check-routes.mjs` | mock | The eight rail entries, every old address (#/tuning, #/assets, #/logs, #/feedback) landing on its tab with the right rail entry, title and selected tab, the persistent Downloads entry and `#/downloads` (including a repeated download landing on the row that is already going), the model page's 模型服务器 / 模型库 split and selected-object context, Back after a redirect, tab clicks and focus, the in-app links to 已下载 and 日志, and a scan for text that points at a removed page. Prints PASS or FAIL per check, exits 1 on any failure. |
| `shoot-devin-019.mjs` | mock | The 0.1.9 object-first model page (server card, library rows, selected-object context), the persistent Downloads entry, `#/downloads` in its active, recent and failure states, and one launch-parameter entry point, at 1600x900 and 860x900 in zh-CN with a row audit on each. The library, running instance and transfer are seeded in the page (the demo backend's library is empty); the ended records come from `js/downloadreg.js`. Output in `docs/evidence/ui-devin-019/`. |
| `shoot-layout.mjs` | mock | Every screen in light and dark at 1280x800 (one shot per screenful), the rail at 1280x720, 1280x800 and 1600x900, and an audit that lists every row of cards whose bottoms do not line up. Output in `screenshots/layout/`. |
| `shoot-monitor-layout.mjs` | real | The same audit and shots for the monitor (live and history) and the workspace with Qwen3-0.6B running. Refuses below 8 GB free RAM or while cargo runs. |
| `proof-window.mjs` | real | The window against the monitor it starts on (issue #27): the first size is the 90% share of the work area inside the minimum and the maximum, a restart comes back at the remembered size, a remembered size from a bigger screen (4000x3000) comes back as the largest that fits, one under the minimum comes back at the minimum, and maximized is remembered as a flag without overwriting the size to come back at, and the shell stays usable at the minimum (the rail, the content, no sideways overflow, the top bar on screen). 17 checks, one app start per case, throw-away data dir. Needs a debug build with `--features custom-protocol`; run it again on a 150% and a 200% screen for the real check. |
| `proof-import-groups.mjs` | real | Issue #39 part 2: a parent folder is listed as the models it holds (the split shards and the projector stay with their model, the ids are shown), select all/none, only the ticked models are imported as their own `local/<folder>` models, and the imported folder is byte-identical afterwards. 10 checks, zh-CN dark screenshots in `screenshots/issue39-import/`. |
| `proof-misc.mjs` | real | Earlier-Plinth notice and by-reference import (fixture folder, files stay byte-identical), cache cleanup with confirm, start with Windows (test Run key), tray, notification, proxy settings. |
| `proof-179-single-instance.mjs` | real | One Plinth per data folder (issue #179): the first start's window, the X button hiding it to the tray, a second start of the same profile exiting 0 by itself with the first window back and in front (from the tray, and with the window already up), another data folder starting its own instance (which is what keeps the throw-away profiles under `tools/` working), and no stale lock after a hard end. 13 checks over two throw-away profiles; the window state is Windows' own answer (`win-instance.ps1`). Needs a debug build with `--features custom-protocol`. |
| `walk.mjs`, `tour.mjs`, `gateway-check.mjs`, `kbd-check.mjs` | mock | Build with `--features "custom-protocol mock-backend"` first. |
| `make-tray.mjs` | - | Regenerates the two tray PNGs from the tokens. |

Screenshots of the mock are in `screenshots/`; real runs in `screenshots/real/`.

## Languages (简体中文 / English)

The app follows the Windows UI language on first run. Settings → 外观 → 语言 switches it with no restart. The setting `ui_language` is `system`, `zh-CN` or `en`.

- The backend sends a stable snake_case code plus params (`Coded {code, params}`). It never builds a sentence for the screen. The code list is `crates/plinth-core/src/msg.rs` (375 codes). The HTTP gateway keeps English OpenAI and Anthropic bodies and adds `error.code` and `error.params`.
- Catalogs: `ui/i18n/zh-CN.json` and `ui/i18n/en.json`, same keys in both. `msg.<code>` is the message, `msg.<code>.what` and `.why` are the error parts. All other keys start with an area prefix (`models.`, `settings.`, `act.`, `lib.` and so on).
- Templates use a small ICU subset: `{n}`, `{n, num[,d]}`, `{n, size}`, `{n, mem}`, `plural`, `select`, `list`. The Rust version is `plinth-core/src/tmpl.rs`, the JS version is `ui/js/i18n.js`, and both run the same cases.
- JS helpers: `t(key, params)` text, `th` same but HTML-escaped, `ta` for attributes, `lz` for text that re-renders on a language change, `raw(v)` to pass a param through without escaping, `msgText(coded)` for anything that came from the backend.
- Add a code: add it to `msg.rs`, add `msg.<code>` in both catalogs, run `cargo test -p plinth-core` (it fails if a code has no zh or en text). Add a UI string: add the key to both catalogs, then run `node tools/check-i18n.mjs`.
- Style: Chinese stays as written and has no sentence-final 。 (`check-stops.mjs` checks the zh-CN catalog, with a short allowlist of keys that a screen continues). English is plain, short sentence case with periods, and uses straight quotes only, because the UI font draws curly quotes full width.
- Left in English on purpose: engine progress and plan text, hub compatibility notes, app.log, CLI output, the diagnostics zip and the GitHub issue prefill (they carry the interface language).

Checks: `node tools/check-i18n.mjs` (CJK literals outside the catalogs, key gaps, quote rule), `node ../../design/mockups/tools/check-stops.mjs`, `node tools/check-routes.mjs --lang en|zh-CN`, `node tools/shoot-layout.mjs --lang en|zh-CN` (also checks that labels do not wrap or stick out), `node tools/shoot-i18n-states.mjs` (mock, error and running states in both languages), `node tools/real-proof-i18n.mjs` (real backend with Qwen3-0.6B). Screenshots are in `screenshots/i18n/`.
## Hub features (profiles, auto-load, speed test, vision)

**MTP updates of a GGUF shard** (item 112) show on the file row of a model's detail dialog (模型 › 详情): the update sentence,
"升级" and "暂不", or "检查 MTP 更新" when Plinth has no SHA-256 for the file yet. Nothing is hashed on a library sweep: the check
runs from the card, is cancellable and reports progress; "暂不" keeps the notice hidden for that file's digest
(`settings.mtp_not_now`) until the user asks again. The upgrade is a confirm block with the download and both routes (安全: a
verified copy, then one atomic replace; 原地: a journal first, offered only when the second copy does not fit and the file is not
shared with the content store - the block then says why and points at the safe route, which keeps the store's blob and every
other link on the old bytes) and never starts without the user's yes or while the model runs or another program has the file
open. Starts and MTP jobs exclude each other through a lock file per file in the user's local app-data folder (`Plinth\locks`),
named after the file's identity, so the same file has one lock in every library: the loaded model holds it shared until its engine
process has exited, an upgrade or recovery holds it exclusive, so a running model refuses an upgrade and an upgrade refuses a
start - in this app, in a CLI, and across the two. `real/mtp.rs` binds `plinth_engines::mtp` to the app; at start it replays any
journal a crash left behind (`recover_all`) before the gateway opens, logging what it restored; a journal whose file has since
become a shared store blob is refused as not applicable - the file is untouched, the journal is kept and the log says it can be
deleted once the person confirms. A rollback that could not finish is reported as needing recovery with the journal's path,
never as a clean cancel. There is no hub route for it: the commands are Tauri commands like the rest of the library screen.

All of it goes through one Rust command, `hub_call {method, path, query, body}` (`src/real/hub.rs`), which calls the loopback management API (`/plinth/v1`) of the gateway. Only an allow-list of routes passes (models, settings, profiles, projectors, fit, autoload, running, bench); loading and stopping a model are not on it and still go through `instance_start` and `instance_stop`. `ui/js/hub.js` turns a refusal into a plain sentence chosen by the error code. Where it shows: saved profiles in 工作台 › 参数; the per-model 允许自动加载 switch and 视觉 setting in 模型 › 已下载 and in the model detail; the global auto-load card in 设置; the 测速 panel and the running configuration in 工作台 and 监控 › 实时; speed-test records and cancelled/error rows in 监控 › 历史请求; the 自动加载 and 视觉 badges (mist) in 工作台, 监控 and the model lists. The memory estimate in 参数 adds the projector (and draft or MTP weights when a model has them) from the engine's own resource check. `monitor.rs` reads `host.running()` so a model loaded by the gateway shows as auto-loaded.

## Disk use

The disk budget (`PLINTH_MAX_NEW_BYTES`, a guard for tests and unattended runs, unset for normal users) is one cumulative total per library over all runs. It counts model downloads, engine and tool downloads, unpacking, conversion output, the native Basalt pack (the download, or the patch and the pack it rebuilds; the patch is given back as soon as it is deleted) and engine updates. It does not count the app's own update download (`<data>\updates`, one signed installer kept in memory while it downloads), and it has no reservation across processes: two programs using one library each see only what the other has already written. The desktop guard (`real/guard.rs`) asks that book for the room that is left, so a plan is refused when what is already counted leaves less than it
needs. The texts in the confirm dialog and the budget errors say this (`common.stops_automatically_if_exceeded`, `msg.budget_*`, `msg.guard_*`).

`target/` is about 3.6 GB after a debug build and a custom-protocol build. Local Tauri CLI: 17 MB in `node_modules/`.

## Known gaps

- The tray icon switches on instance state, but that was not looked at on a real taskbar (screenshots capture the
  web view only). The tray menu itself was not clicked by a script; `quit_app` runs the same code.
- Only llama.cpp runs. Nothing else of `plinth-engines` is on main yet.
- `%APPDATA%\Plinth` is also where the Electron prototype keeps its data; the real default location was not used by
  any test. Settings files do not clash by name (`settings.json`, `desktop-ui.json`), but the two apps share the folder.
- Importing a big folder hashes every file (about 5.5 min for 36 GB on this PC, runtime `Cas::import`); the UI shows
  a progress bar with the file name but no percentage.
- `catalog_refresh` takes several minutes through the mirror (30 repos probed, 7 min limit).
- Keyboard: Tab can leave the modal tutorial for the window frame in WebView2, then returns on the next Tab.
- The NSIS installer was not rebuilt or installed in this round.
- Chinese copy was written by the worker and has not been reviewed by a native editor.
## Layout rules

- Cards in one grid row have the same height. The grid stretches the cells, a card is a flex column, and footers (hint links, chart axes, buttons) carry `pin-end` (or are the last `.chips`) so they line up across the row. Settings is one two-column grid in rows; a column of stacked cards beside one tall card lets its last card grow. On 工作台 the slab and the engine card are two cells of one row and end on the same line; the 统一接口 bar is full width under both. The models page keeps its aside sticky at the top (`position: sticky`) while the open-ended list scrolls beside it; the row audit skips a row with a sticky cell. The small charts on 监控 › 实时 (decode speed and context of the last 20 requests) are drawn from the same request list as the history, and show the history's empty-state line when there is no request yet.
- The rail is one list in `ui/js/rail.js` (id, icon, label, `foot`). Every icon name must exist in `design/icons/sprite.svg`: `node design/mockups/tools/check-icons.mjs` fails otherwise. It has seven entries (工作台, 模型, 准备, 对话, 监控 on top; 设置, 帮助与反馈 at the bottom), so they fit down to 720 px of window height without shrinking.
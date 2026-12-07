# Monitor page and remote access: report

Branch `Scorp1o117/plinth-ui-mockups`, not merged into main. Model that did the work: claude-sonnet-5.5 (Kiro). Model the proofs ran on: Qwen3-0.6B Q8_0 with llama.cpp b12971 CUDA 12, on an RTX 5070 Ti.

## Commands and results

```
. .\crates\plinth-desktop\scripts-env.ps1                       # CARGO_BUILD_JOBS=4
cargo build -p plinth-desktop --features custom-protocol        # ok, 7 to 33 s
cargo test -p plinth-desktop                                    # 35 passed, 0 failed (5 are the new monitor/remote tests)
node design\mockups\tools\check-tokens.mjs                      # ok
node design\mockups\tools\check-stops.mjs                       # ok (51 files)
$env:PLINTH_PLAYWRIGHT_FROM='D:\Workspace\design-director\package.json'
node crates\plinth-desktop\tools\proof-monitor.mjs qwen         # 49/49 checks passed, 126 s
```

`proof-run.txt` is the full output. Highlights:

- Samples and history: state idle -> ready -> generating (during a 3000-token stream) -> ready. 6 requests recorded (3 curl, 1 streamed and aborted by the client, 2 typed in the app chat), the abort shows as a client abort. Table rows equal the `metrics_history` rows. The 1 h filter and the model filter work. The empty state reads "这个时间范围里没有请求" / "还没有请求记录".
- CSV: written through `PLINTH_EXPORT_PATH`, 6 rows plus the header (`export-head.csv`).
- Remote: off by default. Confirm dialog says who can reach the PC, that data is not encrypted and that a running model is stopped. Cancel leaves it off. After "打开并生成密钥": gateway bound to 0.0.0.0:17870, 43-character key. `POST http://192.168.1.160:17870/v1/chat/completions` with the key returns 200, without it 401, with a wrong key 401. The management API returns 403 while remote management is off, 401 with the access key and 200 with the management key once it is on. Regenerating makes the old key return 401 and the new one 200. The app's own chat works with remote on. The LAN request shows in history as "其他设备". Turning remote off rebinds to 127.0.0.1 and the LAN address refuses the connection.
- Keys are not in `settings_get`, `desktop-ui.json` or the diagnostics zip, and are not visible text on the settings page while hidden (the guides show a masked key and the copy buttons carry the real one).
- Firewall: `firewall_check` says no rule. The button opens the confirm with the exact `netsh` command and the UAC note. It was cancelled, and `rule_exists` stayed false. `netsh` was never run.
- Cost of the page: 0.15 % of one core over 20 s for the app plus its 7 webview processes (static help page measured at 1.5 % in the same run, so the page is within noise). Sampler overhead reported by the engine: 0.1 % of one core. 21 DOM mutation batches in 20 s, one per sample. With the window minimised no samples reach the page; after restore the page resyncs (`winstate.ps1`).

## Screenshots (1280x800, light and dark)

`01` monitor live idle, `03` ready, `06` generating, `08` after chats, `09` to `12` history (full, 1 h, exported), `01b` history empty, `05` slab strip generating, `05b` status pill, `04` slab strip ready, `13` network off, `14` enable confirm, `15` on, `16` key shown, `17` history with remote rows, `18` firewall, `19` firewall confirm, `20` management confirm, `21` management on, `22` regenerate confirm, `23` off again.

## Deviations

- No mock-backend support for the new commands. The monitor shows its empty state and settings shows a disabled switch when a command is missing.
- `PLINTH_EXPORT_PATH=<file>` skips the CSV save dialog (scripted proofs only).
- Turning remote on or off stops a running model. The gateway cannot change its listen address, so Plinth rebinds a new one. The dialog says so and the model is not restarted by itself.
- "Current" decode speed is the last finished request. The card says so.
- The metrics host is built at app start only when a library is already chosen. Without one the monitor says "还没有开始记录".
- The first-run default metrics folder is `<library>\metrics`.
- Windows' `is_minimized` in the shell stays true after a restore from outside the app, so the sample pump asks `IsIconic` of the OS (feature `Win32_UI_WindowsAndMessaging` of `windows-sys`).

## Risks

- A model loaded from another device is mirrored into the UI by state events only.
- `Arc::try_unwrap` of the old host can fail if the engine is busy at the moment of the rebind. The user gets a plain error and loopback is restored.
- The elevated firewall path (UAC, exit 1223) is untested.
- Tailscale addresses are listed as LAN addresses because the engine library marks them as recommended.

## Asks for plinth-engines (not edited here)

1. Live decode speed during a request (today only the finished request's speed is known).
2. `Gateway::rebind(listen)` or a changeable listen address, so remote on and off need not stop the model.
3. `loading_progress` for llama.cpp (the loading bar is indeterminate now).

## Disk

New bytes: about 6.3 MB of screenshots and a few KB of metrics. The test library `D:\Workspace\plinth\monitor-test-library` is hardlinks to `metrics-test-library` (0 bytes). `target\` is 18 GB after the debug builds (shared). D: free: 1597 GB.

# LAN chat and manual compaction · #230

The screenshots use synthetic messages and a fixture model. All listeners bound to ephemeral loopback ports. No physical phone, LAN traversal, firewall, real engine, model quality or native WebView2 run was tested. The settings screen uses fixture IPC and a clipboard spy. Its address and firewall status are examples.

| Edge viewport | Captures |
| --- | --- |
| 360 × 780, touch, zh-CN, real gateway and fake SSE upstream | [8 tokens left](mobile-warning.png) · [original retained](mobile-failed.png) · [after compaction](mobile-compacted.png) · [follow-up](mobile-followup.png) |
| 1280 × 850, en, desktop UI modules with fixture Tauri bridge | [copy address](desktop-address.png) · [8 tokens left](desktop-warning.png) · [after compaction](desktop-compacted.png) · [follow-up](desktop-followup.png) |

With different English and Chinese fixture texts, compaction changes the active usage to ≈114 (desktop) and ≈138 (mobile). The desktop reply retains its historical 1528-token footer. Both follow-ups receive 96 measured tokens and show 1440 left. Failed or cancelled compaction preserves 1528/1536.

## Reproduce

1. Run `cargo check -p plinth-desktop` to stage the UI and `cargo test -p plinth-engines --test lan_chat` to build the fixture and check the permission boundary.
2. From the repository root run `python crates/plinth-desktop/tools/proof-lan-chat.py <path-to-lan_chat-test-executable>` with Python Playwright and Edge installed. The script starts the ignored fixture itself. Output goes to `target/lan-chat-evidence`.
3. In `crates/plinth-desktop`, run `node --test tools/test-*.mjs`. The context tests exercise independent requests, splitting a Unicode turn, second-pass reduction, cancellation, empty or stale output, insufficient space and no progress. The chat race tests exercise the desktop bridge.

## Scope

The page uses a short-lived in-memory session sent only to the same origin, separate from management. Use a trusted network. Plain HTTP does not encrypt keys or messages. Existing no-key management policy is unchanged. The browser uses the published default instance, or another published instance when default is unavailable.

Usage is the last request's engine total where available. An estimate marked ≈ budgets UTF-8 bytes and message overhead. The engine's reported context or effective launch context is used when known. Unknown limits disable compaction. The manual text-only operation keeps the last complete exchange and draft, reserves template and reply space, and stops after at most six passes or 48 calls. These guards cannot guarantee an exact tokenizer fit. Chats with attachments or incomplete turns are excluded.

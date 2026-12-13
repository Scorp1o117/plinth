# LAN chat and manual compaction · #230

The screenshots use synthetic messages and a fixture model. Tests used loopback only. No physical phone, LAN traversal, firewall change, real engine or model quality was tested. The separate native run below uses a mock backend. The settings screen uses fixture IPC and a clipboard spy. Its address and firewall status are examples; the copy-address screenshot is withheld because it showed a LAN-shaped fixture address.

| Edge viewport | Captures |
| --- | --- |
| 360 × 780, touch, zh-CN, real gateway and fake SSE upstream | [8 tokens left](mobile-warning.png) · [original retained](mobile-failed.png) · [after compaction](mobile-compacted.png) · [follow-up](mobile-followup.png) |
| 1280 × 850, en, desktop UI modules with fixture Tauri bridge | copy address (screenshot withheld) · [8 tokens left](desktop-warning.png) · [after compaction](desktop-compacted.png) · [follow-up](desktop-followup.png) |

With different English and Chinese fixture texts, compaction changes the active usage to ≈114 (desktop) and ≈138 (mobile). The desktop reply retains its historical 1528-token footer. Both follow-ups receive 96 measured tokens and show 1440 left. Failed or cancelled compaction preserves 1528/1536.

## Independent follow-up on 7c728540

- An invalid chat token and a malformed inference body returned 400 before the fix. A socket test now sends only the headers and receives 401 without uploading any body. A 4,097-byte login returns 413. The session is checked again after upload for expiry or rotation. A management-only rotation preserves the chat session (200), then an access-only rotation rejects it (401).
- On stop the old page lost the original prompt when a new draft was present. [Retry and draft](mobile-retry.png) shows both. Edge then retries, encounters a synthetic stream error, edits the draft and retries successfully. Only the original question goes upstream.
- [Windows WebView2 with a pending file](native-pending.png) and [after removal and summary](native-summary.png) use Tauri mock IPC, a seeded conversation and a disposable profile. The native test attaches 2 KiB via the picker input, checks the disabled control and direct handler, and verifies the chip and draft survive. After manual removal the current count changes from 1528 to ≈328 of 1536. The old footer stays at 1528. The summary text is a demo response.
- The registry test uses two CPU fake engines without desktop services. It verifies 512 for default, 1536 after default stops, and null after relaunch without a limit. Live slot data takes priority over the matching launch. The fake engines exercise the launch fallback. Edge separately checks the unknown-limit label and hidden summary action.
- Local results were 318 Node tests, 3,058 i18n keys per language, eight gateway instance tests and one session test. The ignored test serves as the browser fixture.

## Reproduce

1. Run `cargo check -p plinth-desktop` to stage the UI and `cargo test -p plinth-engines --test lan_chat` to build the fixture and check the permission boundary.
2. From the repository root run `python crates/plinth-desktop/tools/proof-lan-chat.py <path-to-lan_chat-test-executable>` with Python Playwright and Edge installed. The script starts the ignored fixture itself. Output goes to `target/lan-chat-evidence`.
3. In `crates/plinth-desktop`, run `node --test tools/test-*.mjs`. The context tests exercise independent requests, splitting a Unicode turn, second-pass reduction, cancellation, empty or stale output, insufficient space and no progress. The chat race tests exercise the desktop bridge.

4. Run `cargo test -p plinth-engines --test gateway_instances`. For the native proof on Windows, build `cargo build -p plinth-desktop --features mock-backend,custom-protocol` immediately before `python crates/plinth-desktop/tools/proof-lan-chat-native.py`. Use only the mock binary. Its demo gateway uses loopback port 17870. The script uses an ephemeral WebView2 debugging port and a fresh data directory.

## Two-device acceptance still required

No authorized pair of an isolated LAN test gateway and a second client was identified. Saved Orca host names alone do not establish an approved test service. Neither local Edge nor local WebView2 proves network traversal.

1. On machine A use an already approved private test gateway running this revision, a disposable access key, a distinct disposable management key, and a synthetic streaming backend with a 1536-token context. Keep existing network and firewall settings. If the gateway is unavailable, stop here. Do not expose the loopback fixture or reuse production credentials.
2. On a second physical device B open the copied LAN URL ending in `/chat` in a private tab. Record the distinct device identities and confirm A sees B's LAN address. Verify a wrong key and the test management key fail, then connect with the disposable access key.
3. Send two synthetic questions. Have the fixture return 1528 total tokens on the second exchange. Check 8 left. Stop a slow answer while typing another draft, retry the original, force a stream failure and retry again. Verify the new draft is unchanged and absent from the retry payload.
4. Fail a summary and check unchanged history and usage. Complete another and check the estimate refreshes, the earlier exchange is summarized, and the recent exchange and draft survive. Return 96 tokens on follow-up and check 1440 left. Rotate the test access key on A and verify B must reconnect. Close the private tab and retire the test keys. Record only sanitized results.

## Scope

The page uses a short-lived in-memory session sent only to the same origin, separate from management. Use a trusted network. Plain HTTP does not encrypt keys or messages. Existing no-key management policy is unchanged. The browser uses the published default instance, or another published instance when default is unavailable.

Usage is the last request's engine total where available. An estimate marked ≈ budgets UTF-8 bytes and message overhead. The engine's reported context or effective launch context is used when known. Unknown limits disable compaction. The manual text-only operation keeps the last complete exchange and draft, reserves template and reply space, and stops after at most six passes or 48 calls. These guards cannot guarantee an exact tokenizer fit. Chats with attachments or incomplete turns are excluded.

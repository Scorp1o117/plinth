# Custom LAN access key (0.1.9) — evidence

The LAN access key was generated only. It can now be entered, saved and replaced by the person — in the desktop app's
Settings → 网络 and in the managed `/admin` settings — while *Regenerate* still makes a fresh random one.

## What the screenshots show (1600 × 860, light and dark)

| File | What it shows |
| --- | --- |
| `01-settings-access-key-masked-*.png` | Settings → network, key mode on: the current key is masked (`••••`), with reveal, copy, *Regenerate…* and the new *Use your own…* action. |
| `02-settings-your-own-key-*.png` | The custom-key editor open: the typed key is masked (`type=password`), the rule ("16 to 128 printable characters, no spaces") is beside the label, and the hint says the old key stops at once (no overlap). |
| `03-settings-access-key-replaced-*.png` | After saving: the new key is in use and masked again, and the toast says devices using the old key must enter the new one. |
| `04-settings-after-restart-*.png` | The same profile after a real app restart: the custom key is still the one in use, still masked. |

`TEST-TRANSCRIPT.txt` is the command-by-command transcript (the proof at the end runs against the real app).
`REPORT.txt` is that proof's 26 checks, all PASS.

## The rule (and why)

**16 to 128 printable ASCII characters (0x21–0x7E), no spaces.** The key is used as a single HTTP header token
(`Authorization: Bearer …` or `x-api-key: …`), so a space, line break, non-ASCII character or control character could be
mangled on the way — they are refused. 16 characters is far beyond a guessable value while staying easy to type or paste;
128 keeps a pasted blob from growing `settings.json` (when there is no credential store). Surrounding whitespace is trimmed;
whitespace-only and empty values are refused. The rule lives in one place,
`plinth_runtime::settings::custom_access_key`, and the app, the gateway's `/admin` patch validator and both pages repeat the
same rule. An error names the field and the rule, **never the typed value**, and the value is never logged.

## What the proof checks (temp profile, LAN on, keys required, real HTTP)

* The generated (43-character) key still works, and no request is admitted without a key.
* Settings: mask by default, reveal works, the custom field is masked while typing, the eye reveals without losing the
  typed value, saving asks first.
* Saving takes effect at once: the old generated key → **401**, the typed key → **200**; the new key is masked again and
  absent from the visible page.
* `/admin`: signing in with the new access key, a change without the CSRF token is **403**, a weak key is **400** with the
  field named and no echo, a second custom key saves, every admin session ends (**401** on the old cookie), the old
  access key → **401**, the admin-page key → **200**.
* No key in `settings.json`, `desktop-ui.json`, any profile log or the page console.
* A real restart of the app: the custom key is still the one in use, the generated key stays **401**, the custom one **200**,
  and the key is still masked and out of every profile file.

## Compatibility and security

* An existing auto-generated key stays valid until it is changed: loading a settings file does not rewrite the key or any
  unrelated setting (test: `a_custom_access_key_survives_a_save_and_a_restart_and_leaves_other_settings_alone`).
* Only the authenticated management surfaces can change it: the app's own settings command (local IPC) and
  `POST /plinth/v1/admin/settings`, which is already behind a logged-in admin session (or the management key / local proof /
  the documented no-key LAN mode) and behind the CSRF token for state-changing requests.
* Replacing a key ends every live `/admin` session (`Gateway::set_security` / `rebind`) and the next request with the old
  key is 401: no overlap window. External clients re-enter the new key.
* The key is write-only in views: `/admin` still answers `{"set": true}` / `lan.access_key_set`, never the value; the
  page can read it only on this PC through the app's own `remote_keys` command (existing behaviour, masked by default).

## Test transcript summary

| Command | Result |
| --- | --- |
| `cargo test -p plinth-runtime --lib` | 194 passed |
| `cargo test -p plinth-engines --lib gateway::` | 42 passed (includes the new patch-rule test) |
| `cargo test -p plinth-engines --test admin_web` | 12 passed (includes `a_custom_access_key_can_be_set_from_the_page_and_the_old_key_stops_at_once`) |
| `cargo test -p plinth-engines --test remote` | 24 passed, 1 ignored |
| `cargo test -p plinth-engines --test lan_admin` | 4 passed |
| `node crates/plinth-engines/tests/admin_state.mjs` | ok |
| `node crates/plinth-desktop/tools/check-i18n.mjs` | ok (2595 keys in both languages) |
| `node crates/plinth-desktop/tools/proof-access-key-019.mjs` | 26/26 checks passed |

Run on Windows with Rust 1.100.1 and Node 24.16.0; `cargo check`/`cargo build -p plinth-desktop --features custom-protocol`
succeed. A full `cargo test -p plinth-engines --lib` on this machine also reports unrelated failures in the
disk-space/conversion and `qwen4_tests::native_tokenizer` tests under parallel load; each of those passes when run alone
(`convert::tests::a_step_that_writes_more_than_it_estimated…`, for example), and none touches the settings, admin or gateway
files changed here.

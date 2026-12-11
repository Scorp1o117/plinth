# 0.1.8 P0-D: first-run network detection, per-source diagnostics, manual priority

Screenshots and the PASS/FAIL log come from the demo backend, driven by
`crates/plinth-desktop/tools/shoot-netdiag-018.mjs`:

```powershell
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
cd crates/plinth-desktop
node tools/shoot-netdiag-018.mjs
```

The script writes the ten pictures below plus `proof-netdiag-018.txt` into this folder. Each run gets a throwaway profile
(its own `settings.json`, so the language is the stored setting) and the demo reachability profile named by
`PLINTH_MOCK_NET`:

| `PLINTH_MOCK_NET` | What the demo answers |
| --- | --- |
| `blocked_github` (default) | `hf-mirror.com`, `modelscope.cn` and the GitHub mirror answer; `huggingface.co`, `api.github.com`, `github.com` and both update manifests (`latest.json` on GitHub and the signed copy on Pages) do not. The shape of the audit's China profile, with Pages also out of reach. |
| `modelscope` | Both Hugging Face bases are out of reach and ModelScope answers, so the check has an order to suggest. |
| `offline` | Nothing answers. |
| `ok` | Everything answers. |

**The rows are fixtures; the rule and the settings are not.** The demo backend answers `network_diagnose` with the same
report shape the real one builds, and it runs the *real* recommendation rule (`plinth_runtime::netdiag::recommend`) over
those rows. "Use this order" writes the real `settings.json` of the profile (`source_order`, `endpoints`,
`modelscope_endpoints`, `github_mirrors`, `network_source`), and every PASS in the log is read back from the rendered page.
No request leaves the machine while these pictures are taken.

| File | What it shows |
| --- | --- |
| `01-netdiag-1600-zh-CN.png` | Settings › Network diagnosis at 1600: one line per source, grouped by journey, with what answered (status, milliseconds), what failed, and what to try. The summary names the mirror that still works and the manual update path; the update sources are the two manifests the 0.1.8 channel really reads (the GitHub release asset and the signed copy on Pages). |
| `02-manual-1600-zh-CN.png` | The manual priority beside it: the order radios, the Hugging Face and ModelScope base lists, the GitHub mirror list (new in this PR, audit U2) and "Order from: the defaults" — the line that says where the current order came from. |
| `03-netdiag-1600-zh-CN-suggested.png` | With both Hugging Face bases out of reach, the check suggests `ModelScope first`, names the lists it would write, and says nothing changes until the button is clicked. |
| `04-netdiag-1600-zh-CN-applied.png` | After "Use this order": the suggestion is gone (it is the order now), `ModelScope first` is stored, and the provenance line reads "the network check (you confirmed it)". A later hand edit turns the same line into "your own edit" (checked in the log, not pictured). |
| `05-netdiag-1600-zh-CN-offline.png` | Nothing answers: the four manual paths stay on screen — import local model files, copy the download links, install an engine from a file, update Plinth by hand. No dead end. |
| `06-netdiag-1600-en.png` | The same card in English. |
| `07-netdiag-1024-zh-CN.png` | 1024 wide, Chinese: one column, no sideways scroll (measured in the log). |
| `08-netdiag-1024-en.png` | 1024 wide, English. |
| `09-first-run-1600-zh-CN.png` | First start: the welcome page runs the same check quietly with a shorter timeout, shows one short line and the suggested order with "use the suggested order" / "keep it for now". The wizard's own buttons work whether or not the check has answered. |
| `10-first-run-1600-en.png` | The same first-run line in English. |

What the pictures do not and cannot show:

- **A real blocked network.** These are fixtures that copy the audit's profile. A China mainland line without a VPN was not
  available for this PR, so whether `hf-mirror.com` really answers the API call the probe uses, whether
  `plinth.sc117.org/updates/latest.json` is reachable from there, and how a real WebView2 network stack reports a
  middlebox reset are still the open questions of `docs/network-audit-china-no-vpn.md` §9. On a real blocked line the
  probe states are whatever the requests return; the row wording and the rule do not change.
- **Every engine source.** The diagnostic probes `api.github.com`, `github.com`, the configured mirrors and the update
  manifests. It does not probe `codeload.github.com`, `raw.githubusercontent.com` or the NVIDIA hosts some engine assets
  also need; a download that fails there still reports its own error on the engine card.
- **The model journeys themselves.** A green row means "this base answered `GET /api/models?limit=1`" (Hugging Face) or
  "this base answered at all" (ModelScope, whose listing API needs a repository id). It is reachability, not a statement
  that every model on that base can be planned.

Trust: this change adds no network source of its own, relaxes no checksum, signature, size or host rule, and sends no
token. A probe never carries the Hugging Face or ModelScope token, prints URLs without userinfo or query, and reads at
most two kilobytes of an answer (a captive portal that answers `200 text/html` to `latest.json` is a wrong answer, not a
working source). Every order the check suggests is a suggestion until the person clicks it, and applying it goes through
the same `settings_set` validation as typing it by hand.

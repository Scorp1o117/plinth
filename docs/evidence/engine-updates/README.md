# Engine update evidence, Windows x64, 2026-12-12

The following observations are a point-in-time snapshot. Run `gh api repos/OWNER/REPO/releases/latest` and inspect the release body, assets, sizes and digests. For llama.cpp also query `releases?per_page=20`. For Basalt compare the selected converter paths to `git/trees/v0.7.3?recursive=1`.

| Engine | GitHub observation | Offline regression using successive synthetic releases |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp/releases/tag/v1.1.1) | Stable v1.1.1 points to b12977. [b13171](https://github.com/ggml-org/llama.cpp/releases/tag/b13171) has both llama-b13171-bin-win-cuda-12.4-x64.zip and cudart-llama-bin-win-cuda-12.4-x64.zip. Stable-only lookup therefore showed an older target for b13132. b12971 is a local rollback candidate, independent of discovery. | b13132 → b13171 → b13172 with stale stable pointer and a newer incomplete release |
| [Strata](https://github.com/Niko1221/Strata/releases/tag/v0.2.29) | v0.2.29 ships 0.1.77 Windows CUDA 12/13 engines. The app and engine version differ. | 0.1.77 → 0.3.90 → 0.3.91 with generated feed, tarball, executable receipts, control ZIP and profile helper |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata/releases/tag/v0.2.20-poly.13) | Windows CUDA asset ends in 3a6089fcbb7c60ba.zip. Compare release tags even when BUILD.json repeats an internal engine version. | poly.20 → poly.21 with distinct source revisions |
| [Basalt](https://github.com/jesdga95/basalt/releases/tag/v0.7.3) | Four OS/architecture runtime files. No converter asset or GitHub release digest for the generated source ZIP. | v1.8.4 → v1.9.0 with same-release source assets. v1.9.1 lacks the converter CLI and must leave v1.9.0 active. |

[Published list](https://github.com/Scorp1o117/plinth/releases/tag/engine-manifest) sequence 1 contains b12971, Strata 0.1.77, PolyStrata poly.12 and Basalt v0.7.1. A check used to accept the first mirror response for up to 24 hours and skip the install path's official digest lookup. The old loader fetched the list and its signature independently through mirrors. A missing or stale list could therefore leave a check at mirror-only trust. This explains a possible Strata failure, but the screenshot cannot establish the user's exact network or signature failure. Refresh now tries GitHub first, pairs each list with the signature at the same origin, resets the per-Updater list cache and preserves signature rejection, key rotation and sequence checks. Metadata ETags stay tied to their origin. A rate-limited or unreachable origin can still prevent verification.

## Basalt

The old resolver required a compiled tag pin twice. New source-only releases use the exact runtime tag, the official recursive Git tree and direct HTTPS codeload. Every selected file must match its Git blob ID. Reject incomplete trees, extra or missing files, duplicate destinations and excessive input. Compute SHA-256 over the verified source ZIP and enforce it again on download and reuse. A matching source release asset with an official digest or an existing signed entry can avoid the tree lookup. A mirror cannot supply trust. A source-only check currently reads the source ZIP (about 12 MB for v0.7.3).

- Windows runtime, 81,687,865 bytes, SHA-256 `7da2e73c36262bec8d7d320eea5ac13eb8257989ff031332bd4975535ab11fbb`.
- Source, 12,574,039 bytes, SHA-256 `ba3963f93b128125a3907579492c40833b0f351efc88dd2ddf445e208de56056`. Git tree `fc721dec25adfb0ea7fb1dcbc2bd05c6508599af`. Verified the real ZIP against the tree and rejected a changed convert.py blob ID.

Run `cargo build -p plinth-engines --examples` then `cargo test -p plinth-engines --test engine_update --test update`. For the opt-in live test set PLINTH_PROBE_PYTHON to an absolute Python executable and run `cargo test -p plinth-engines --test engine_update live_basalt_upgrade_and_rollback -- --ignored --nocapture`. PLINTH_PROBE_USE_GH opts into the local GitHub CLI account for API rate limits. The old build is a disposable fixture. No model is loaded. Pack input hashing and CLI probes cannot establish full conversion, GPU inference, MTP or model compatibility. The optional MTP mapping remains specific to v0.7.1. Unknown archive layouts and incompatible interfaces need adapter work. Offline distribution of new digests still requires the existing release operator's signing and publication workflow. No production key was used.

## Desktop fixtures

The actual Engines page update component rendered in Chromium with simulated states. Settings uses the same component, actions and store. The blocked row illustrates missing converter evidence.

![Chinese check and rollback](zh-CN.png)
![English download progress](en.png)

### Review regression checks

- The two synthetic Strata releases share a control filename and ZIP but supply different profile helpers. The control paths differ. Rolling back restores the previous script. A mismatched capability record on rollback and an unreadable record on reactivation are both rebuilt with the selected executable digest.
- Chromium rendered both update cards in one document. Switching Settings → Engines → Settings → Engines preserved the hidden card, updated only the visible progress bar at 21% and 65%, and left no duplicate update IDs.

### Local GGUF and CUDA reproduction

The reported folder was named `llama-b12971-bin-win-cuda-13.5-x64`. The screenshot shows a successful version check followed by an engine error loading `GLM-5.3-Flash-vocab.gguf` (missing `token_embd.weight`). It does not establish the complete tensor directory or DLL contents. The old selector accepted any sufficiently small GGUF by name and size. The new unattended selector reads headers and tensor directories, considers all shards and their combined size, skips vocabulary-only exports and avoids a mandatory embedding name. Explicit selection through the native picker leaves unusual architectures to the engine. A server-only check leaves model support unverified.

A folder with ggml-cuda.dll and no bundled CUDA runtime used to fall through to CUDA 12. The regression fixture now reports CUDA 13 for the release-style 13.5 directory and gives bundled CUDA runtime evidence precedence. This fallback is a package hint, not a driver or GPU probe.

The local reproduction screenshot is not included because it showed the engine's local folder path; the folder name, the version check and the engine error are described above.

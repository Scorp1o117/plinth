<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/brand/plinth-app-slab-edge.svg">
  <img src="site/assets/brand/plinth-app-pebble.svg" alt="Plinth" width="96" height="96">
</picture>

# Plinth

**pick a model. plinth runs it.**

[English](README.md) | [简体中文](README.zh-CN.md)

[![Latest release](https://img.shields.io/github/v/release/Scorp1o117/plinth?label=release&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases/latest) [![Total downloads](https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=downloads&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases) [![License](https://img.shields.io/github/license/Scorp1o117/plinth?label=license&color=1C1D1E)](LICENSE) [![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-1C1D1E)](#requirements-and-limits) [![Website](https://img.shields.io/badge/website-plinth.sc117.org-1C1D1E)](https://plinth.sc117.org/)

### [Download v0.1.8 for Windows x64](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_x64-setup.exe) · [Linux x86_64: .deb](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_amd64.deb) · [Linux x86_64: AppImage](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_amd64.AppImage)

Windows x64 installer · Linux x86_64 (Ubuntu 24.04+, Debian 13+; the AppImage needs FUSE to run directly) · [release page](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.8) · <sub>SHA-256 in the release</sub>

[Website](https://plinth.sc117.org/) · [Releases](https://github.com/Scorp1o117/plinth/releases) · [Report an issue](https://github.com/Scorp1o117/plinth/issues/new/choose)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/screenshots/workspace-zh-dark.png">
  <img src="site/assets/screenshots/workspace-en-light.png" alt="Plinth Studio: the running model, GPU memory, live speed and the fixed local API address" width="880">
</picture>

</div>

Plinth is a desktop app and command line for Windows 10/11 x64 and Linux x86_64 (Ubuntu 24.04+, Debian 13+) that runs local language models for you. It checks your hardware, judges whether a Hugging Face model will run on it (without downloading the whole model first), downloads the files, starts an inference engine, and gives every other app one fixed local address: `http://127.0.0.1:17870/v1` (OpenAI-compatible, and Anthropic Messages for tools such as Claude Code). The Windows installer is per-user and needs no administrator rights; on Linux the deb installs system-wide with `apt`. It ships an interface in English and Simplified Chinese.

## What's new in 0.1.8

0.1.8 is six things: a shell built around the objects you manage, model families with an explicit switch, a signed update channel that crosses mirrors, every engine file through the mirrors with a signed engine list, ModelScope as a full model source, and a network check with a managed `/admin` page. The release notes are on the [v0.1.8 release page](https://github.com/Scorp1o117/plinth/releases/tag/v0.1.8).

- **A shell built around objects (#196).** Engine management, deployment state and monitoring move out of one mixed Studio into pages for the model, the engine and the running instance, with the existing motion language and the legacy routes kept. The engine list is one compact card per engine, and a segmented control moves only its own pill.
- **Model families, an explicit switch, MTP Auto/Off (#163).** One folder's model, split shards, vision projector, PLE table and MTP draft layer are one row with their roles; a row with several model files opens a picker and remembers the choice; switching models is one explicit action (`instance_switch`, `409 already_loading` while busy) instead of stopping the engine by hand; and drafting is Auto (pairing an MTP file in the model's own folder, `-md … --spec-type draft-mtp`) or Off, now for llama.cpp as well as PolyStrata.
- **A signed update channel, ordered sources, mirror-safe URLs (#205).** `latest.json` travels with a detached `latest.json.minisig`; the updater checks the signature before it reads a URL, SHA-256 or size, tries its sources in order (a mirror may carry the bytes, never change them), stops on a bad signature, keeps the accepted state, and refuses downgrades, replays and stale documents. The manifest shape stays 0.1.5+ compatible. The release key is not published yet, so a 0.1.8 build still accepts the unsigned manifest and the update card says so ([docs/update-channel.md](docs/update-channel.md)).
- **Every engine file through the mirrors, and a signed engine list (#214).** All four engines now come through the configured GitHub mirrors (default `gh-proxy.com`, `PLINTH_NO_MIRROR` honoured), with one bounded attempt per source and a failure that names the source and the cause. `engine-manifest.json` — the versions Plinth has verified with every file's size and SHA-256, signed with minisign — supplies the checksum when `api.github.com` cannot be reached; pins still win, a mirror's own answer still installs nothing, and a wrong signature stops the walk. The compiled-in key is a test key and no document is published yet, so until then the `api.github.com` fallback behaves exactly as before ([docs/engine-manifest.md](docs/engine-manifest.md)).
- **ModelScope as a full model source (#215).** Search, probe and plan from ModelScope, not only its bytes: `modelscope:` / `modelrepo:` addresses and `modelscope.cn` pages are accepted, Hugging Face stays the identity authority while it answers (a ModelScope file is used only when path, size and SHA-256 agree), an explicit ModelScope address locks the plan to it, and the plan names the source of every file ([docs/modelscope-source.md](docs/modelscope-source.md)).
- **A network check (#221) and a managed `/admin` (#207).** Settings › Network probes every model endpoint, ModelScope base, `api.github.com`, `github.com`, the configured mirrors and the update manifests, shows one row per source with what answered and what to try, and suggests an order you apply explicitly (the first start runs the same check quietly); nothing is narrowed silently, and the interface language decides nothing ([docs/network-check.md](docs/network-check.md)). The gateway's `/admin` page now signs in with the management key (server-side session cookie, CSRF token, per-address limiter, one audit line per action) and edits the settings, lists models and engines, and checks, updates or rolls back an engine through the desktop app; the 0.1.7 no-key LAN mode still needs no sign-in.
- **Also in 0.1.8:** a failed start no longer locks engine selection (#144); a found Basalt build keeps its CUDA DLLs and Strata desktop installs are listed (#124); a model with no per-layer table is no longer refused on Strata's GGUF route (#165); the engine-blocked error names the Windows policy (#172) and the Smart App Control FAQ says it has no allowlist (#175); one Plinth per data folder, with a second start bringing the first window forward (#179); the "no thinking by default" switch reaches a start and survives a save (#194, #211); `plinth hw` asks the storage stack before PowerShell and `plinth net` names the desktop program (#208); and PolyStrata takes `--kv nvfp4` with the engine's own conversation-cache sizing (#216).

Known limits in 0.1.8: a two-card Strata start can still size a context past the model's trained window (rope scaling is later work); `nvfp4` is offered for PolyStrata only and there is no MXFP8 cache option; #216 was tested in code and not on real hardware; the single-instance lock is Windows-only, so a second start on Linux behaves as it did in 0.1.7; and the signed engine list and the update manifest's release key are still to be published.

## Why Plinth

<table>
<tr>
<td width="50%" valign="top"><strong>Check the fit before the download</strong><br>Plinth reads GGUF and safetensors headers straight from Hugging Face and says whether this PC can run the model, how much video memory it needs and which quant to take. No 40 GB mistake to undo.</td>
<td width="50%" valign="top"><strong>Recommended, never forced</strong><br>The auto-pick is only advice. Choose the model, the quant and any engine that lists the model, tune context, layers and KV cache, and keep several named profiles per model.</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>Verified, resumable downloads</strong><br>Every file is hashed with SHA-256 while it downloads, a damaged file is quarantined instead of installed, and an existing model folder is imported by content-addressed hard link so the same weights cost disk once. Hugging Face is the default source; ModelScope can be chosen in Settings as an alternative with an explicit fallback order (#80, second stage; its check is still the Hugging Face fingerprint).</td>
<td width="50%" valign="top"><strong>One address for every app</strong><br>The port does not change when the model does: OpenAI-compatible on <code>/v1</code>, plus Anthropic Messages. Cherry Studio, Chatbox, VS Code, Open WebUI and Claude Code take the same address.</td>
</tr>
<tr>
<td width="50%" valign="top"><strong>Live monitor and benchmark</strong><br>Prefill and decode speed, time to first token, context usage, and VRAM, RAM and GPU utilisation sampled through NVML once a second, with a built-in benchmark to compare engines on this PC.</td>
<td width="50%" valign="top"><strong>Updates that can go back</strong><br>All four engines update with one click after a start-up test; a failed test keeps the old build and any build can be rolled back. The app itself updates over a separately signed channel.</td>
</tr>
</table>

Also: optional LAN sharing with an admin page (off by default; no key needed on your own network, a key if you want one), zero telemetry, and a UI you can switch between Simplified Chinese and English at any time.

## Screenshots

<details>
<summary>More screenshots: monitor, tuning, benchmark</summary>

<br>

<table>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/monitor-en-light.png"><img src="site/assets/screenshots/monitor-en-light.png" alt="Live monitor: speed, context window and NVML GPU metrics" width="100%"></a><br><sub><strong>Live monitor</strong> — tok/s, time to first token, context use, VRAM, RAM and GPU load</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/tuning-light.png"><img src="site/assets/screenshots/tuning-light.png" alt="Run options and video memory estimate" width="100%"></a><br><sub><strong>Run options</strong> — context, GPU layers, KV cache and Flash Attention with a live VRAM estimate and the exact engine command (Chinese UI shown)</sub></td>
</tr>
<tr>
<td width="50%" valign="top"><a href="site/assets/screenshots/bench-light.png"><img src="site/assets/screenshots/bench-light.png" alt="Built-in benchmark and hardware overview" width="100%"></a><br><sub><strong>Benchmark</strong> — prefill, decode and first-token latency on this PC (Chinese UI shown)</sub></td>
<td width="50%" valign="top"><a href="site/assets/screenshots/workspace-zh-light.png"><img src="site/assets/screenshots/workspace-zh-light.png" alt="Plinth Studio in the light theme, Chinese UI" width="100%"></a><br><sub><strong>Studio</strong> — the same view as the hero, Chinese UI, light theme</sub></td>
</tr>
</table>

</details>

## Quick start

1. **Install.** Download [Plinth_0.1.8_x64-setup.exe](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_x64-setup.exe) and run it. It installs for the current user in `%LOCALAPPDATA%\Plinth`, so there is no administrator prompt. The installer has no Windows code signature yet, so SmartScreen will warn: compare the SHA-256 in the release, then choose **More info → Run anyway**.
2. **Pick a model.** Open **Models** and search Hugging Face, or point Plinth at a folder you already have. Plinth reads the headers and tells you whether it fits before anything is downloaded; the first-run wizard offers a model for this PC's class if you would rather be led through it.
3. **Start it and connect.** Press start in **Studio**. Plinth downloads the engine build for this card, verifies it, starts it and serves the fixed address. Copy that address into any app, or use the snippets below.

### On Linux (x86_64)

0.1.8 ships Linux packages built on the pinned `ubuntu-24.04` runner: the **deb** for Debian/Ubuntu and derivatives, and the **AppImage** for everything else. Direct download: [`Plinth_0.1.8_amd64.deb`](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_amd64.deb) · [`Plinth_0.1.8_amd64.AppImage`](https://github.com/Scorp1o117/plinth/releases/download/v0.1.8/Plinth_0.1.8_amd64.AppImage).

```bash
sudo apt install ./Plinth_0.1.8_amd64.deb   # pulls in the runtime dependencies, WebKitGTK among them
```

```bash
chmod +x Plinth_0.1.8_amd64.AppImage && ./Plinth_0.1.8_amd64.AppImage
```

Both packages need glibc 2.39 or newer — Ubuntu 24.04+ or Debian 13+; Debian 12 and older will not run this build. The deb declares the WebKitGTK 4.1 runtime (`libwebkit2gtk-4.1-0`, with GTK 3 and libsoup 3) and names GTK 3 as `libgtk-3-0t64 | libgtk-3-0`, so `apt` resolves it on Ubuntu 24.04 (where the package is `libgtk-3-0t64`) and on the older name; the AppImage bundles what it needs, including the vendor-neutral GL/EGL dispatch libraries `libEGL.so.1`, `libGL.so.1`, `libGLX.so.0` and `libGLdispatch.so.0`, so a host without `libegl1` still starts it, but it may still not start on a distribution whose system libraries are much older or newer. The AppImage also carries the command line at `usr/bin/plinth`, first on the PATH the app and the processes it starts see, so `plinth --version` works from its environment; the deb installs the same command at `/usr/bin/plinth`. On a system without FUSE the AppImage cannot mount directly: run `./Plinth_0.1.8_amd64.AppImage --appimage-extract-and-run`, or `--appimage-extract` and then `squashfs-root/AppRun`. The engine catalogs carry Linux packages (llama.cpp, Strata, PolyStrata and Basalt CUDA builds), and GPU detection reads `/sys/class/drm`.

What was verified: on Ubuntu 24.04 under WSL2 with an RTX 4080 SUPER — the release build, `plinth hw` hardware detection, a llama.cpp CUDA smoke run (6/6), the deb install plus the GUI's first screen, and the AppImage extracted plus GUI. Other distributions and bare-metal Linux have not been exercised yet, and starting Strata and Basalt on Linux is still best-effort. The packages are unsigned. From 0.1.7 the app updates them itself: an AppImage downloads the next release, checks the SHA-256 and the size from `latest.json`, and replaces itself without root; a `.deb` install downloads the new package and shows the `sudo apt install ./Plinth_<version>_amd64.deb` command for you to run (Plinth never runs `sudo`). From 0.1.8 the manifest can also arrive through a mirror, with its detached `latest.json.minisig` beside it and the sources tried in order; the release key is not published yet, so the signature is accepted but not required, and the update card says when a manifest came unsigned ([docs/update-channel.md](docs/update-channel.md)). On Windows the installer remains the supported path. Details and limits: [docs/linux-updates.md](docs/linux-updates.md).

### Connect your apps

**OpenAI-compatible** (Cherry Studio, Chatbox, VS Code, Open WebUI, the OpenAI SDKs):

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth        # any value works on this PC; the app's guide suggests this one
```

**Claude Code** uses the Anthropic API, and the address there has no `/v1`:

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:17870"
$env:ANTHROPIC_AUTH_TOKEN = "plinth"
claude --model plinth-local
```

`--model` takes the instance name Plinth shows; `plinth-local` is the fallback the app itself puts there. Plinth converts Anthropic-format requests for the current model (experimental in this release).

**curl**, with the model name from `plinth status --json` (`ready.model`):

```bash
curl http://127.0.0.1:17870/v1/chat/completions -H "Content-Type: application/json" \
     -d '{"model":"<model>","messages":[{"role":"user","content":"Say hi"}]}'
```

**Choosing another model from a client.** Plinth runs one model at a time, so choosing a different model in the client
is a switch. When the request names a model whose "Allow auto-load" is on, Plinth stops the running model, loads the
one it names and answers that request with it; `GET /v1/models` lists the models a client may name. It never stops a
model while another request is being answered: that request gets `409 switch_busy` with `Retry-After`, and for the
length of a switch any request for another model gets `409 another_model_loading`, also with `Retry-After`. The switch
can be turned off in the settings ("Switch models when a request asks for another one").

A reasoning model (Qwen3 and the templates like it) writes its thinking before the answer. Ask for none with
`"reasoning_effort": "none"`, or `"chat_template_kwargs": {"enable_thinking": false}`; Anthropic's `/v1/messages` takes
`"thinking": {"type": "disabled"}`. The gateway maps them to the field the running engine reads (llama.cpp's chat template);
Strata, PolyStrata and Basalt decide reasoning when they start, so a request cannot change it there. `GET /health` says
which of the two applies. Details in [`docs/cli-for-agents.md`](docs/cli-for-agents.md).

## LAN access and the admin page (0.1.7, managed in 0.1.8)

LAN access is still off by default. It is now one switch, and **it needs no key by default**: the owner's decision for
0.1.7 is that managing and calling Plinth on your own network should be as simple as opening a URL. That is a deliberate
convenience mode, not an oversight, and the app says so where the switch is.

**Turn it on** in Settings → *Let other devices use it*. Then, from any device on the same private network:

```text
API:          http://<this PC's LAN IP>:17870/v1
Admin page:  http://<this PC's LAN IP>:17870/admin
```

The app shows both addresses with copy buttons, plus who is connected (IP, last request). Which addresses are accepted:

| Source | No-key LAN mode (default) | "Require a key" on (the 0.1.6 rules) |
| --- | --- | --- |
| `127.0.0.1` / `::1` | always, no key | access key for `/v1`, management key for `/plinth/v1` |
| private LAN: `10/8`, `172.16/12`, `192.168/16`, IPv6 ULA `fc00::/7`, link-local `fe80::/10` | no key, `/v1` and `/plinth/v1` alike | access key for `/v1`; `/plinth/v1` only with remote management on and its own key |
| anything else (a public address) | refused with 403 | refused with 403 |

So even when the gateway is bound to `0.0.0.0`, a machine that is exposed to the internet does not serve it: only private
source addresses are admitted. **Tailscale and other CGNAT addresses (`100.64/10`) are not in that set** and are refused
too; the addresses both the app and `/admin` list are only ones the gateway accepts. State-changing requests
(POST/PUT/PATCH/DELETE) must also carry this PC's address as `Host`, and a browser `Origin` must match it or the app's own
origin; that is the DNS-rebinding/CSRF guard, which stays on in no-key mode. **If you put a reverse proxy in front, it must
preserve the original `Host` header** or every state-changing request is refused.

**The risk, in plain words:** with no key, anyone who can reach the address on your LAN can call the API, load, switch and
stop models, and change the LAN switches on `/admin`. Use it on a network you trust (home, your own office), not on public
Wi-Fi. Turn on *Require a key* for the 0.1.6 behaviour; the access key still lives in the operating system's credential
store.

The access key no longer has to be a generated one (0.1.9): Settings → 网络, and the `/admin` settings, accept a key you
type — 16 to 128 printable characters without spaces — and *Regenerate* still makes a fresh random one. Saving replaces
the key at once: there is no overlap, the old key answers 401 from the next request on, and every signed-in `/admin`
session ends, so devices and admin pages have to be given the new key. The key is masked by default, with reveal and
copy, and it is never logged, echoed in an error, or written to `settings.json`.

The `/admin` page is served by the gateway itself, in Chinese and English, and works without a key in no-key mode; with
keys required it asks for the management key. In 0.1.8 it is a full management surface and not only a status view
([#207](https://github.com/Scorp1o117/plinth/pull/207)): signing in exchanges the management key for a server-side
session cookie (HttpOnly, SameSite=Strict, Secure over HTTPS) and a CSRF token, the key itself never reaches the browser,
a per-address limiter locks out after five wrong keys in five minutes, and every action appends one audit line (time,
action, model, client address, how the caller was admitted). The page shows status (running model, port, uptime, connected
clients, per-card VRAM, context occupancy, prefill/decode speed, the last requests and the audit log), lists models and
their switch and stop actions, edits the settings the app also owns (library folder, default engine for new loads, proxy,
source order and addresses, GitHub mirrors, LAN switch and port, update mode and address, and write-only secrets, validated
by the gateway and masked on the way out), and lists the installed engine builds with check, update and rollback. It never
shows a key, browses files or runs a shell. With the LAN mode **off**, the page is readable on this PC but stays disabled
until a session with a program that writes settings is there: changing anything from a program on this PC still needs the
local management token, which only the desktop app has.

## Engines

All four engines are listed and start like any other; nothing is bundled in the installer. Each build is downloaded on demand for this PC's card and checked against its official SHA-256.

| Engine | Upstream | What it reads | Where it runs |
| --- | --- | --- | --- |
| **llama.cpp** | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF directly, no conversion | Windows and Linux: processor, Vulkan, or CUDA 12/13 builds; always the last fallback |
| **Strata** | [Niko1221/Strata](https://github.com/Niko1221/Strata) | a native `.strata` pack, converted once (Qwen4-35B-A3B today) | NVIDIA CUDA 12 (Pascal, Volta, or a driver older than 580) and CUDA 13, AMD HIP (RX 6000 / 7000 / 9000), Intel Arc Battlemage G31 SYCL |
| **PolyStrata** | [simplexai-labs/PolyStrata](https://github.com/simplexai-labs/PolyStrata) | dual-shard GGUF in place, no conversion | NVIDIA CUDA 13, AMD HIP (RDNA 1 to 4 and the integrated parts, such as Strix Halo) |
| **Basalt** | [jesdga95/basalt](https://github.com/jesdga95/basalt) | a native `.basalt` pack; a plain GGUF is converted first, the slower route Basalt documents | RTX 50 (Blackwell) only; verified on official v0.7.1, and Plinth locks no version — another version or a build of your own imports and starts the same way |

### Which engine Plinth recommends

The order is a table of the card's class, and an engine's own answer takes its row out when it has no route for the model at all. `--engine` always wins over this order.

| Card | Order |
| --- | --- |
| RTX 50 (Blackwell), plain GGUF | PolyStrata → Strata → Basalt → llama.cpp |
| RTX 50, a native Basalt pack | Basalt |
| RTX 30 / 40 (Ampere, Ada) | PolyStrata → Strata → llama.cpp |
| RTX 20 / GTX 16 (Turing) | Strata → PolyStrata → llama.cpp |
| GTX 10 / V100 (Pascal, Volta), or a driver older than CUDA 13's floor | Strata (CUDA 12) → llama.cpp (PolyStrata is listed with "no package") |
| AMD RDNA 3, RDNA 4 and Strix Halo | Strata → PolyStrata → llama.cpp |
| AMD RDNA 2 (RX 6000) | llama.cpp → Strata → PolyStrata |
| AMD RDNA 1 (RX 5000) | PolyStrata → llama.cpp (Strata is listed with "no package") |
| Intel Arc Battlemage G31 | Strata (SYCL) → llama.cpp; other Arc cards lead with llama.cpp |
| No supported card, or the processor alone | llama.cpp |

Only one RTX 5070 Ti 16 GB was tested for real, with Qwen4-35B-A3B from the SC117 file set. The AMD, Intel and CUDA 12 packages were downloaded, checked and unpacked here but never run on those cards, and the UI says so on every model card. Another model is offered with a warning, the engine decides, and its own error is shown if it cannot start.

## For agents

`plinth.exe` ships next to the app on Windows (`%LOCALAPPDATA%\Plinth` by default; Settings has "Add plinth to my PATH", off by default and user PATH only); on Linux the deb installs it at `/usr/bin/plinth` and the AppImage keeps it inside the package at `usr/bin/plinth`. It is built for scripts and coding agents: no command reads stdin, output is English, and `--json` is a global flag (`PLINTH_JSON=1` turns it on for the session).

- With `--json`, stdout is **one JSON object** with `"schema": 1` — or, for commands that stay up (`run`, `serve`, `gateway`, `quickstart`, `metrics live`), one object per line with an `"event"` name.
- A failure prints one object on stderr and nothing on stdout, for example `{"schema":1,"error":{"code":"model_not_found","params":{"id":"x"},"message":"no model \"x\" in the library"}}`.
- The exit code is the verdict:

| Code | Meaning |
| ---: | --- |
| 0 | done |
| 1 | error; with `--json` the reason is on stderr |
| 2 | a check said no: stale stamp, corrupt blob or hash mismatch, model does not fit, a guard refused |
| 3 | missing: no such model, file, blob or repository; nothing answers at that address |
| 4 | refused because an engine or model is running or loading |
| 5 | cancelled before the work finished |
| 6 | engine update failed; the old build is still active |
| 64 | usage error |

```powershell
$plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe'
& $plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json    # judge a repo from its headers, exit 0
& $plinth models fit <model> --json                        # exit 0 fits, 2 does not
& $plinth download <repo> <file> --dry-run --json          # ask what a download would write, write nothing
& $plinth download <repo> <file> --modelscope-endpoint https://modelscope.cn  # honour the settings source order
& $plinth cache scan --json                               # the leftovers a cleanup could delete; writes nothing
& $plinth run <model.gguf> --json                          # a ready line carries api_base and model
```

The full contract — every command, what it prints, what it writes and which guard it keeps — is in [docs/cli-for-agents.md](docs/cli-for-agents.md). A ready-made agent skill is in [skills/plinth-cli](skills/plinth-cli/SKILL.md).

## Build from source

On Windows you need Windows 10 or 11 x64, Rust 1.85 or newer (MSVC toolchain, `x86_64-pc-windows-msvc`), the Visual Studio Build Tools with the Windows SDK, and Node.js only for the desktop tools.

```powershell
cargo test --workspace
cargo build --release -p plinth-cli                      # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol # debug desktop app with the UI embedded
```

On Linux (Ubuntu 24.04+, the supported floor) you need Rust 1.85 or newer, Node.js for the Tauri CLI, and the Tauri 2 system libraries:

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libappindicator3-dev librsvg2-dev patchelf
cd crates/plinth-desktop && npm ci   # the Tauri CLI from the lockfile; the version cannot drift
cargo test --workspace
cargo build --release -p plinth-cli                      # target/release/plinth
cargo build -p plinth-desktop --features custom-protocol # debug desktop app with the UI embedded
```

The installer (NSIS, with updater signing) is built from `crates/plinth-desktop`; `pwsh scripts\release-build.ps1` builds `plinth.exe` first and then the app from the same commit, and needs the updater key (see the file header). The Linux packages follow the same steps in `.github/workflows/linux-package.yml` (`tauri build --bundles deb,appimage --config tauri.linux.json`, no signing key, built on the pinned `ubuntu-24.04` runner so the packages need glibc 2.39 and no newer). `scripts\msvc-env.ps1` is the maintainers' portable-toolchain helper and is not needed with a normal Rust and Build Tools install. The proof scripts in `crates/plinth-desktop/tools` write into a work folder that `PLINTH_WORK` selects (default: the folder above your checkout). Where the app looks for updates and where its links point is set in `crates/plinth-desktop/release-config.env`.

## Requirements and limits

- **Windows 10/11 x64 and Ubuntu 24.04 x86_64 are tested; other distributions, and bare-metal Linux, have not been exercised yet**, and there is no macOS build. Linux needs glibc 2.39 or newer (Ubuntu 24.04+, Debian 13+; Debian 12 and older will not run this build). An NVIDIA CUDA card is recommended; AMD, Intel and the processor alone run through llama.cpp and the engines' own packages.
- **The installer is not code-signed.** Windows SmartScreen warns on first run; verify the SHA-256 before you continue. The Linux packages are unsigned too. On Windows, app updates carry a separate package signature; from 0.1.7 a Linux install updates in the app as well — the AppImage checks the SHA-256 and size from `latest.json` and replaces itself, and a deb is downloaded with the `sudo apt install` command shown (Plinth never runs `sudo`). From 0.1.8 the update manifest is also checked against a detached `latest.json.minisig` and may come from a mirror, but the release key is not published yet, so an unsigned manifest is still accepted and the update card says so. The engine updater installs builds Plinth has a checksum for (pinned in Plinth, supplied by the signed engine list, or published by GitHub's own API), and every engine file now comes through the configured GitHub mirrors; another version you import, or a build of your own, starts the same way, checked for source and integrity, and an incompatible one shows the engine's own error. The signed engine list is not published yet and its compiled-in key is a test key, so engine updates still fall back to `api.github.com` when a mirror cannot vouch for a file.
- **Engines are downloaded on demand, never bundled.** The specialist engines were verified on one model family, on one PC; another model is offered with a warning and the engine decides. A GGUF on Basalt is converted first (about 37 GB, only after you agree, and slower than a native pack), and a Strata conversion today is about 25 GB and about 60 minutes.
- **PolyStrata maps about 11.5 GB of per-layer table into RAM.** With less free memory than the verified run had it pages from disk, so loading is slower; Plinth warns rather than refusing.
- **A two-card Strata start can size a context past the model's trained window.** The verified Qwen4-35B-A3B GGUF declares 1,048,576 tokens and Plinth caps there, while Strata treats 262144 as the trained window unless rope scaling is passed, so the pair-sized `--max-context 563456` makes the engine warn; keeping the context inside the trained window, or passing `--rope-scaling yarn --rope-scale 2.15`, is a Strata follow-up that 0.1.8 does not do.
- **`nvfp4` conversation memory is PolyStrata only, and there is no MXFP8 cache option.** The cache list now offers `f16`, `q8_0`, `q4_0` and `nvfp4`; a plan refuses `nvfp4` for Strata and llama.cpp by name, and the engine that has the format decides whether the model and card can take it. `nvfp4` (#216) was tested in code and not on real hardware, and an MXFP8 cache is not offered in 0.1.8.
- **The single-instance lock is Windows-only.** A second start on Windows brings the first window forward instead of failing on port 17870; on Linux a second start behaves as it did in 0.1.7.
- **Estimates are estimates.** Video memory, loading progress and non-live speed are worked out from this PC and the file headers, and the interface marks them as such. Downloads cannot be speed-limited yet.

## FAQ

**The engine will not start: Windows says "应用程序控制策略已阻止此文件" / "this file has been blocked by your application control policy", with `os error 4551`.**

Plinth's engines are unsigned builds, and Windows' security policy refuses to start a program it cannot vouch for: **Smart App Control** on or in its evaluation mode, a **WDAC** or **AppLocker** policy a machine or an administrator turned on, or an antivirus that quarantined the download. The failure is about the engine binary, not about the model, the download or Plinth: the file is on disk and was verified, and `CreateProcess` refused to run it. Plinth now names that in the error (`Windows blocked the engine`, with the blocked path) and says it on the engine card and the prepare page before you start. Any one of these fixes it: turn Smart App Control off under **Windows Security → App & browser control → Smart App Control** (Windows cannot turn it back on without reinstalling; evaluation mode is the middle setting); if you administer a **WDAC** (App Control for Business) or **AppLocker** policy, add an allow rule for the `engines` folder in that policy — Smart App Control itself has no allowlist, only on, evaluation and off, and family editions of Windows have no policy editor, so there is nowhere to add such a rule for it; or move the model library to another drive (Settings → Storage) so the engine is installed somewhere the policy does not cover. To check the state yourself: `Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' VerifiedAndReputablePolicyState` — `0` is off, `1` is on, `2` is evaluation mode.

## Privacy and security

- **Zero telemetry.** No analytics, no accounts, no crash reporting. Plinth talks to Hugging Face for models and to GitHub for updates, and to nothing else.
- **Remote access is off by default.** Turned on, it listens on the local network over plain HTTP. 0.1.7 introduced the convenience mode and 0.1.8 keeps it: private LAN addresses **without a key by default** (described above); "Require a key" restores the 0.1.6 access key and management key. Either way only private source addresses are admitted, and state-changing requests are checked against `Host`/`Origin`. A VPN or another encrypted link is still the answer across untrusted networks. Remote auto-load is separately off by default; switching models on a request is on by default, and only between models whose own auto-load is allowed.
- **Secrets stay in the operating system's credential store, never in a settings file.** On Windows the Hugging Face token and the gateway keys live in Windows Credential Manager; on Linux they live in user-only files (mode 0600, in a 0700 folder) under the app's data folder. Older plaintext values are migrated and cleared on both.
- **Feedback shows a preview first.** The diagnostic bundle is redacted for your keys and user folder, engine logs are not attached by default, and the browser opens only after you confirm.

## What is in this repository

| Path | What it is |
| --- | --- |
| `crates/plinth-core` | content-addressed file store, model manifests, build fingerprints |
| `crates/plinth-hub` | judge a Hugging Face model from file lists and GGUF/safetensors headers: fit, VRAM estimate, quantization |
| `crates/plinth-runtime` | hardware profile, resumable downloader, data root and settings |
| `crates/plinth-engines` | engine adapters, process supervisor, unified local gateway, engine updates |
| `crates/plinth-cli` | `plinth.exe`, the command line, built for people and for agents |
| `crates/plinth-desktop` | the Tauri 2 desktop app (plain HTML, CSS and ES modules, no front-end framework) |
| `site/` | the static website, <https://plinth.sc117.org/> |
| `docs/` | architecture notes, the CLI contract, release notes |
| `docs/roadmap.md` | the version document: what shipped, what the next version plans, deferred work and known limits |
| `design/` | tokens, icons, brand marks, mockups |

## License

Apache License 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Copyright 2026 SC117. Security problems go through [SECURITY.md](SECURITY.md), not a public issue.

## Acknowledgements

Plinth is a shell around other people's engines, and their licences and documentation travel with them: [llama.cpp](https://github.com/ggml-org/llama.cpp), [Strata](https://github.com/Niko1221/Strata), [PolyStrata](https://github.com/simplexai-labs/PolyStrata) and [Basalt](https://github.com/jesdga95/basalt). The verified Qwen4-35B-A3B file set comes from SC117 on Hugging Face: <https://huggingface.co/SC117>. The UI font is Resource Han Rounded (SIL Open Font License 1.1, `crates/plinth-desktop/ui/fonts/OFL.txt`); third-party Rust crates are listed in `crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`, and the installer carries the same notices in its `licenses` folder.

---

<sub>This README is in English. The same content in Simplified Chinese is in [README.zh-CN.md](README.zh-CN.md).</sub>

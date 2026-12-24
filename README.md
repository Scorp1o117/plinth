<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/brand/plinth-app-slab-edge.svg">
  <img src="site/assets/brand/plinth-app-pebble.svg" alt="Plinth" width="96" height="96">
</picture>

# Plinth

**pick a model. plinth runs it.**

[English](README.md) | [简体中文](README.zh-CN.md)

[![Latest release](https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=release&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases/latest) [![Total downloads](https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=downloads&color=1C1D1E)](https://github.com/Scorp1o117/plinth/releases) [![License](https://img.shields.io/github/license/Scorp1o117/plinth?label=license&color=1C1D1E)](LICENSE) [![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-1C1D1E)](#requirements-and-limits) [![Website](https://img.shields.io/badge/website-plinth.sc117.org-1C1D1E)](https://plinth.sc117.org/)

### [Download for Windows x64](https://plinth.sc117.org/download/windows/) · [Linux x86_64: .deb](https://plinth.sc117.org/download/deb/) · [Linux x86_64: AppImage](https://plinth.sc117.org/download/appimage/)

Windows x64 installer · Linux x86_64 (Ubuntu 24.04+, Debian 13+; the AppImage needs FUSE to run directly) · [release page](https://github.com/Scorp1o117/plinth/releases/latest) · <sub>SHA-256 in the release</sub>

[Website](https://plinth.sc117.org/) · [Releases](https://github.com/Scorp1o117/plinth/releases) · [Report an issue](https://github.com/Scorp1o117/plinth/issues/new/choose)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="site/assets/screenshots/workspace-zh-dark.png">
  <img src="site/assets/screenshots/workspace-en-light.png" alt="Plinth Studio: the running model, GPU memory, live speed and the fixed local API address" width="880">
</picture>

</div>

Plinth is a desktop app and command line for Windows 10/11 x64 and Linux x86_64 (Ubuntu 24.04+, Debian 13+) that runs local language models for you. It checks your hardware, judges whether a Hugging Face model will run on it (without downloading the whole model first), downloads the files, starts an inference engine, and gives every other app one fixed local address: `http://127.0.0.1:17870/v1` (OpenAI-compatible, and Anthropic Messages for tools such as Claude Code). The Windows installer is per-user and needs no administrator rights; on Linux the deb installs system-wide with `apt`. It ships an interface in English and Simplified Chinese.

## Latest release

[Release notes and checksums](https://github.com/Scorp1o117/plinth/releases/latest)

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

1. **Install.** Download [the Windows installer](https://plinth.sc117.org/download/windows/) and run it. It installs for the current user in `%LOCALAPPDATA%\Plinth`, so there is no administrator prompt. The installer has no Windows code signature yet, so SmartScreen will warn: compare the SHA-256 in the release, then choose **More info → Run anyway**.
2. **Choose a model.** Follow the first-run guide to search for a model or import a local one. Check compatibility before confirming a download.
3. **Start chatting.** Start the model with the recommended settings. When it is ready, send your first message. To change the context length, open the model’s launch settings.

If you placed a split GGUF by hand inside your library (`models/local/<model>/`), the desktop model list may not show it, and the import dialog refuses a folder already inside the library. [Hand-placed split GGUF: a read-only preview with an explicit path](docs/hand-placed-model-preview.md) explains how to check it with `plinth run <first-shard> --dry-run` without moving, copying or registering the files, or changing the list (quoted paths with spaces and standard split names included).

### On Linux (x86_64)

Plinth ships Linux packages built on the pinned `ubuntu-24.04` runner: the **deb** for Debian/Ubuntu and derivatives, and the **AppImage** for everything else. Direct download: [.deb](https://plinth.sc117.org/download/deb/) · [AppImage](https://plinth.sc117.org/download/appimage/).

In the download directory, replace `VERSION` with the version in the downloaded filename and run the command for your package.

```bash
sudo apt install ./Plinth_VERSION_amd64.deb   # pulls in the runtime dependencies, WebKitGTK among them
```

```bash
chmod +x Plinth_VERSION_amd64.AppImage && ./Plinth_VERSION_amd64.AppImage
```

Both packages need glibc 2.39 or newer — Ubuntu 24.04+ or Debian 13+; Debian 12 and older will not run this build. The deb declares the WebKitGTK 4.1 runtime (`libwebkit2gtk-4.1-0`, with GTK 3 and libsoup 3) and names GTK 3 as `libgtk-3-0t64 | libgtk-3-0`, so `apt` resolves it on Ubuntu 24.04 (where the package is `libgtk-3-0t64`) and on the older name; the AppImage bundles what it needs, including the vendor-neutral GL/EGL dispatch libraries `libEGL.so.1`, `libGL.so.1`, `libGLX.so.0` and `libGLdispatch.so.0`, so a host without `libegl1` still starts it, but it may still not start on a distribution whose system libraries are much older or newer. The AppImage also carries the command line at `usr/bin/plinth`, first on the PATH the app and the processes it starts see, so `plinth --version` works from its environment; the deb installs the same command at `/usr/bin/plinth`. On a system without FUSE the AppImage cannot mount directly: run `./Plinth_VERSION_amd64.AppImage --appimage-extract-and-run`, or `--appimage-extract` and then `squashfs-root/AppRun`. The engine catalogs carry Linux packages (llama.cpp, Strata CUDA and AMD HIP builds, PolyStrata and Basalt CUDA builds), and GPU detection reads `/sys/class/drm`.

Earlier Linux tests ran on Ubuntu 24.04 under WSL2 with an RTX 4080 SUPER — the release build, `plinth hw` hardware detection, a llama.cpp CUDA smoke run (6/6), the deb install plus the GUI's first screen, and the AppImage extracted plus GUI. Other distributions and bare-metal Linux have not been exercised yet, and starting Strata and Basalt on Linux is still best-effort. The packages are unsigned. From 0.1.7 the app updates them itself: an AppImage downloads the next release, checks the SHA-256 and the size from `latest.json`, and replaces itself without root; a `.deb` install downloads the new package and shows the `sudo apt install ./Plinth_<version>_amd64.deb` command for you to run (Plinth never runs `sudo`). From 0.1.8 the manifest can also arrive through a mirror, with its detached `latest.json.minisig` beside it and the sources tried in order. Plinth 0.1.9 requires a valid signature ([docs/update-channel.md](docs/update-channel.md)). On Windows the installer remains the supported path. Details and limits: [docs/linux-updates.md](docs/linux-updates.md).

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

**Several models at once.** To keep two or more registered local instances running behind one gateway, write their
definitions with `plinth instance create` (the models and their engine builds must already be installed in that
library), start the gateway in instance mode with `plinth serve --instances`, and start each alias with
`plinth instance start <alias>`; starting one instance leaves the others running. All commands use the same library
(`--library <dir>` or `PLINTH_LIBRARY` if you set one, else the app's library). `GET /v1/models` lists every name that
routes (each instance's alias and optional `model_alias`); put that name in `model` to choose the instance, using the
base URL printed by `plinth serve --instances`. The desktop app keeps its single-workspace-model flow; the full recipe
is in [`docs/cli-for-agents.md`](docs/cli-for-agents.md).

**Two clients at once.** Read each instance's routable id from `GET /v1/models` (its `alias`, or optional `model_alias`)
and put that id in each client's `model` field — for example `agent` for one client and `translate` for the other in
the recipe in `docs/cli-for-agents.md`. With `"stream":true` both streams can run concurrently. Interrupting or
closing one client cancels only that request: the other stream still finishes with `data: [DONE]`, both instances stay
`loaded:true` in `/v1/models` and `running` in `plinth instance list --json`, and the interrupted alias answers again.
Stopping a whole instance is different: `plinth instance stop <alias>` sets its ids to `loaded:false`, and an SSE
stream already receiving from it can end part-way without `data: [DONE]` — do not treat that as a complete reply.
The 503 `instance_not_running` answer applies to new requests naming it after the stop; the other stream can
continue, the other instance keeps running, and `plinth instance start <alias>` brings the stopped one back.
Do not use `plinth stop` to cancel one request — it stops the gateway. The streaming commands and recovery checks are
in `docs/cli-for-agents.md`; they describe the local llama.cpp instances above, not every engine.

**Chat plus embeddings at once.** A separate embedding instance already loaded in the same gateway (for the
llama.cpp example, its definition has `launch.embedding: true`) can serve `/v1/embeddings` while the two chat streams
are running. Take its actual `id` from `GET /v1/models` (its `alias`, or optional `model_alias`) and put that id in
`model`. The recorded check sent this request to the same gateway while both chats were still active:

    curl -s "$GATEWAY_URL/v1/embeddings" -H 'Content-Type: application/json' \
      -d '{"model":"embed","input":"Plinth three-way overlap check"}'

Use the base URL printed by `plinth serve --instances` for `GATEWAY_URL`. A 200 JSON response carries the vector in
`data[0].embedding` and the response `model` names the routed instance; its length is the model's own dimension — 768
for the EmbeddingGemma Q3_K instance in the recorded check, not a fixed value for other models. While both chat streams
are still receiving chunks, `/v1/models` keeps all three instances' ids `loaded:true` and both chats continue to `[DONE]`.
Loaded together is only co-residency; actual concurrency is sending this embedding request while the chat streams are
active. Support and dimensions belong to the engine/model: these steps cover the local llama.cpp CPU instances above,
not every engine or GPU, and promise no speed or autonomous orchestration.

**Wrong model ID or endpoint.** `loaded:true` in `GET /v1/models` only says the instance is loaded; it does not
guarantee that the model supports the endpoint you call. Pick the actual `id` by purpose — a chat instance for
`/v1/chat/completions`, an embedding instance for `/v1/embeddings` — and put that id in `model`. If the gateway returns
an explicit error, check the `model` id and endpoint against `/v1/models` and the instance's configured purpose, then
retry the corrected pair on the same gateway. In the two measured requests that explicitly named a model ID, the
request was not automatically forwarded to another instance; no promise is made that internal aliases or downstream
response IDs stay unchanged. In the recorded official v0.2.0 local llama.cpp CPU checks, an embedding ID on chat
returned HTTP 500 `server_error` and a
chat ID on `/v1/embeddings` returned HTTP 501 `not_supported_error` — these are examples from the verified instances,
not universal status codes; error text, retry behavior and recovery depend on the engine/model, with no automatic fix
promised.

**Same model file, two instance IDs.** Two definitions can point at the same model file under different aliases/model
aliases. In the recorded official v0.2.0 local llama.cpp CPU check, `alpha`/`alpha-chat` and `beta`/`beta-chat` both
started from one file; `/v1/models` listed all four IDs `loaded:true` — choose the instance's ID there for each request —
and explicit requests returned response models `alpha-chat` or `beta-chat` with metrics attributed to `alpha` or `beta`.
After `plinth instance stop alpha`, requests naming `alpha`/`alpha-chat` returned 503 `instance_not_running` with alias
`alpha` and were not automatically routed to `beta`; `beta`/`beta-chat` kept answering. Reading the same file does not mean shared memory or zero extra resource
use: these are two engine processes/ports with their own memory/context footprint. This covers official v0.2.0 local
llama.cpp CPU only — not a GPU or all-engine guarantee.

**Restarting the gateway normally.** For a non-default library, pass the same `--library <dir>` (or set
`PLINTH_LIBRARY`) to every `plinth instance` command; `plinth stop` uses the gateway URL instead. Stop each instance
normally, then stop the gateway: `plinth instance stop alpha --library <dir>`,
`plinth instance stop beta --library <dir>`, `plinth stop --url http://127.0.0.1:<gateway-port>`. Start
`plinth serve --instances --library <dir> --listen 127.0.0.1:<gateway-port>` in the foreground and run the next
commands in another terminal. Before manually starting any instance, the same library still lists the definitions
and aliases; `/v1/models` shows `alpha`, `alpha-chat`, `beta`, `beta-chat` all `loaded:false`, and requests naming any
of them return 503 `instance_not_running` with alias `alpha` or `beta` and are not routed to the other instance. Then
explicitly start only one: `plinth instance start alpha --library <dir>`. In the recorded official v0.2.0 local
llama.cpp CPU check, `alpha`/`alpha-chat` became `loaded:true` and answered, while `beta`/`beta-chat` stayed
`loaded:false` and `beta` stayed stopped (503 with alias `beta`). This covers only the normal
stop-all-instances-then-gateway restart above; it does not describe restarting a gateway while instances are running,
crash recovery, or other engines' automatic behavior.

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
- **The Windows installer has no Authenticode signature.** SmartScreen may warn on first run. Check the SHA-256 on the release page. The Windows in-app updater verifies the installer signature. The app and engine manifests use separate signing keys.
- **Engines are downloaded on demand, never bundled.** The specialist engines were verified on one model family, on one PC; another model is offered with a warning and the engine decides. A GGUF on Basalt is converted first (about 37 GB, only after you agree, and slower than a native pack), and a Strata conversion today is about 25 GB and about 60 minutes.
- **PolyStrata maps about 11.5 GB of per-layer table into RAM.** With less free memory than the verified run had it pages from disk, so loading is slower; Plinth warns rather than refusing.
- **A two-card Strata start can size a context past the model's trained window.** The verified Qwen4-35B-A3B GGUF declares 1,048,576 tokens and Plinth caps there, while Strata treats 262144 as the trained window unless rope scaling is passed, so the pair-sized `--max-context 563456` makes the engine warn; keeping the context inside the trained window, or passing `--rope-scaling yarn --rope-scale 2.15`, is a Strata follow-up that 0.1.8 does not do.
- **`nvfp4` conversation memory is PolyStrata only, and there is no MXFP8 cache option.** The cache list now offers `f16`, `q8_0`, `q4_0` and `nvfp4`; a plan refuses `nvfp4` for Strata and llama.cpp by name, and the engine that has the format decides whether the model and card can take it. `nvfp4` (#216) was tested in code and not on real hardware, and an MXFP8 cache is not offered in 0.1.8.
- **Windows and Linux limit the desktop app to one instance per data directory.** That app can manage multiple engine instances.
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
| [`docs/byok-chat-guide.md`](docs/byok-chat-guide.md) | using your own API key in Plinth; the section on including the previous round is not yet released |
| `design/` | tokens, icons, brand marks, mockups |

## License

Apache License 2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). Copyright 2026 SC117. Security problems go through [SECURITY.md](SECURITY.md), not a public issue.

## Acknowledgements

Plinth is a shell around other people's engines, and their licences and documentation travel with them: [llama.cpp](https://github.com/ggml-org/llama.cpp), [Strata](https://github.com/Niko1221/Strata), [PolyStrata](https://github.com/simplexai-labs/PolyStrata) and [Basalt](https://github.com/jesdga95/basalt). The verified Qwen4-35B-A3B file set comes from SC117 on Hugging Face: <https://huggingface.co/SC117>. The UI font is Resource Han Rounded (SIL Open Font License 1.1, `crates/plinth-desktop/ui/fonts/OFL.txt`); third-party Rust crates are listed in `crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt`, and the installer carries the same notices in its `licenses` folder.

---

<sub>This README is in English. The same content in Simplified Chinese is in [README.zh-CN.md](README.zh-CN.md).</sub>

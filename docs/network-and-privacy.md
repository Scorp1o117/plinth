# LAN access, the admin page and privacy

[简体中文](network-and-privacy.zh-CN.md) · [README](../README.md)

## What Plinth connects to

**Zero telemetry.** No analytics, no accounts, no crash reporting. Plinth connects only to do something you use:

| For | Where |
| --- | --- |
| Finding and downloading models | Hugging Face, through `hf-mirror.com` first and then `huggingface.co` by default; ModelScope if you choose it. The order and the addresses are yours to change in Settings |
| Downloading and updating engines | GitHub releases, and any GitHub mirror you add |
| Updating Plinth | the update manifest on GitHub or `plinth.sc117.org`, and any source you add |
| Chatting with your own API key | the service you set up, and only after you confirm each message ([guide](byok-chat-guide.md)) |

More on sources and the built-in check: [network-check.md](network-check.md), [modelscope-source.md](modelscope-source.md), [update-channel.md](update-channel.md).

## Privacy and security

- **The model runs on this PC**, so what you type in a local chat is not sent anywhere.
- **Remote access is off by default.** Turned on, it listens on the local network over plain HTTP. 0.1.7 introduced the convenience mode and 0.1.8 keeps it: private LAN addresses **without a key by default** (described below); "Require a key" restores the 0.1.6 access key and management key. Either way only private source addresses are admitted, and state-changing requests are checked against `Host`/`Origin`. A VPN or another encrypted link is still the answer across untrusted networks. Remote auto-load is separately off by default; switching models on a request is on by default, and only between models whose own auto-load is allowed.
- **Secrets stay in the operating system's credential store, never in a settings file.** On Windows the Hugging Face token and the gateway keys live in Windows Credential Manager; on Linux they live in user-only files (mode 0600, in a 0700 folder) under the app's data folder. Older plaintext values are migrated and cleared on both.
- **Feedback shows a preview first.** The diagnostic bundle is redacted for your keys and user folder, engine logs are not attached by default, and the browser opens only after you confirm.

## LAN access

LAN access is still off by default. It is one switch, and **it needs no key by default**: the owner's decision for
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

The access key no longer has to be a generated one (0.1.9): Settings → Network, and the `/admin` settings, accept a key you
type — 16 to 128 printable characters without spaces — and *Regenerate* still makes a fresh random one. Saving replaces
the key at once: there is no overlap, the old key answers 401 from the next request on, and every signed-in `/admin`
session ends, so devices and admin pages have to be given the new key. The key is masked by default, with reveal and
copy, and it is never logged, echoed in an error, or written to `settings.json`.

## The admin page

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

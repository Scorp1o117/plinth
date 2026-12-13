# Security policy

## Reporting a vulnerability

Please do not open a public issue, discussion or pull request for a security problem.

Report it privately through GitHub: open the **Security** tab of this repository and choose **Report a vulnerability**
(<https://github.com/Scorp1o117/plinth/security/advisories/new>). Include the Plinth version, what you did, what you saw,
and what an attacker could gain. Do not attach real tokens, keys or personal files; redact them first.

You will get an answer within 7 days. This is a one-person project, so a fix can take longer; the report stays private until
a fixed version is out or we agree on a date.

## What counts

Examples: the local gateway answering requests it should refuse (other origins, other machines while Remote access is off),
a way to make the app run or write something outside its folders, a flaw in how updates or engine downloads are verified, a
secret (Hugging Face token, ModelScope token, gateway key) that leaks into logs, diagnostics bundles or issue reports.

Out of scope: problems that need the attacker to already control your Windows account, the engines Plinth downloads (report
those upstream: llama.cpp, Basalt, Strata, PolyStrata), and the missing Windows code signature of the 0.1.0 installer (known).

## Threat model

Plinth runs as you, on your PC, and opens a local HTTP gateway (`127.0.0.1:17870` by default). Who may do what:

| Who | Inference API (`/v1/...`) | Management API: reads (`/plinth/v1/status`, `/models`, `/metrics`) | Management API: anything that changes something |
|---|---|---|---|
| You (the Windows user who runs Plinth): the app, `plinth.exe` | yes | yes | yes, by proving that you know your local management token (no key, also in remote mode) |
| **Another Windows user on the same PC**, or a program running as another account | yes while Remote access is off (any local TCP client can reach loopback; nothing in the request says who sent it) | yes | **no** by default: `401` without a proof of the token, which they cannot read (the loopback exemption below is the one opt-in exception). If they take the port while Plinth is not running, `plinth` refuses to talk to them (below) |
| Another program running as you | yes | yes | yes, if it reads your Credential Manager. This is the boundary: a program that already runs as you can do what you can. Out of scope. |
| A web page in your browser (any origin) | only pages on `localhost` / `127.0.0.1`; other origins get `403` | only the app's own origin (`tauri.localhost`) or the gateway's own `/admin` page | the app's own origin, or the gateway's `/admin` page after a sign-in (the local exemption below is the exception) |
| A web page on another localhost port (a dev server, a chat web UI) | yes, as before | `403` | `403` |
| Another device on the network | only with Remote access on, and the access key | only with remote management on, and the management key | the same, with the management key. `shutdown` is never remote. |

What the **local management token** is: 32 random bytes created on first start and stored in Windows Credential Manager, which
only your Windows user can read. Stopping the program, unloading or loading a model, changing settings, profiles, auto-load or
running the speed test all need a proof that the caller knows it, also from this PC. The token itself **never goes over the
wire**, not even to 127.0.0.1, and is never printed, never written to a log, a diagnostics bundle or `settings.json`. The
remote access key and the management key are for **other devices**; the token does not replace them.

The **Hugging Face token** and the **ModelScope token** (issue #80) are stored the same way — Windows Credential Manager on
Windows, the user-only file store on Unix — and never in `settings.json`, logs or diagnostics bundles (a diagnostics bundle
shows only `<redacted>`). Each goes only to its own registry's origin (`https://huggingface.co`, resp.
`https://modelscope.cn`, or a configured base of that registry), decided per request URL and per redirect hop: a download
that falls back from one source to the other never offers the wrong registry's credentials, a mirror never sees either
token, and a redirect from a token origin down to plain HTTP is refused. Choosing ModelScope as a download source sends
the ModelScope token (when one is saved) to modelscope.cn for the file listing and the resolve request; the signed CDN
address it redirects to carries no credentials. The Hugging Face token is never sent to ModelScope.

How the proof works, and why: a long-lived secret sent as a header goes to whoever listens on the port. While Plinth is not
running, another Windows user can bind `127.0.0.1:17870` and wait for `plinth stop`. So both sides prove it, in a challenge
that carries no credential: `GET /plinth/v1/auth/challenge?c=<32 random bytes>` returns a single-use server nonce (30 s, at
most 256 open) and `HMAC-SHA256(token, "plinth-server-v1" | client nonce | server nonce)`. The command line or the app checks
that proof first. If it is wrong, it stops, sends nothing else (no key, no body) and reports `local_peer_unverified`: something
else is listening on that port. Only then does the request go out, with `x-plinth-local-proof` =
`<server nonce>.<HMAC-SHA256(token, "plinth-client-v1" | server nonce | client nonce | METHOD | path?query | SHA-256(body))>`.
The gateway checks it and uses the nonce up, so a recorded request cannot be replayed, and a proof made for one request is
useless for any other path, method, query or body. **Two guarantees, kept apart.** (1) *This PC*: a request from this PC that carries a valid proof is admitted by the gateway without
any key, whatever the remote settings are (remote access on or off, remote management on or off, loopback exemption on or off).
The command line and the app therefore **never send the remote access key or the management key to an address on this PC**: a
program that passes the challenge through and reads the rest finds neither the token nor a key, only a proof that is good for
that one request. This holds for writes, for reads (`plinth status`, speed-test polling) and for the app's own chat. A request
from this PC without a proof keeps the key rules it had (and a change still needs the proof). (2) *Other devices*: they have no
token and use the keys, as before; the management key is for remote use only, and the proof is never accepted from another
device. `--key` and `PLINTH_MANAGEMENT_KEY` are accepted by the local-only commands and ignored.
Every client of the management API (the command line and the app) follows
no redirects and uses no proxy.

What this does not give you: the proof is not encryption. A program that sits between you and a real gateway can still read
the traffic and pass the one request you made on once (it cannot make another, and it never learns the token). Another program
that runs as you can read your Credential Manager entry, which is out of scope.

### The loopback exemption

`remote.loopback_exempt` is **off by default**. It is turned on for a run by `--loopback-exempt` on `plinth run`,
`plinth serve` or `plinth gateway` when remote access is on and requires keys, or read from a settings file that carries
the field whenever the gateway builds its security from those settings; the desktop app has no switch for it. In that key
mode it lets this PC skip the access key, and the gateway admits a same-origin management request from this PC as the
`/admin` page's own request (`Auth::Exempt`) without the local management token. **A program on this PC that can send what
the local admin page can send may therefore start, switch or stop the running model, or change settings, with no key and no
`/admin` sign-in; the exemption does not add a way to edit model files.** This is the switch's pre-existing behaviour,
kept deliberately. It is not the no-key LAN mode
(private LAN clients admitted without a key are a different switch), no other device gets the local exemption, and the
unsigned `/admin` page still disables every write control, so its read-only panel does not become a write page. Keep it on
only when you trust every other user and program on this PC; on a shared PC, leave it off.

What is **not** protected: the inference API on loopback while Remote access is off. Another Windows user on the same PC can
send chat requests to the model you loaded (they use your GPU, they cannot read your files or change your settings). If that
matters on a shared PC, do not leave a model loaded, or turn Remote access on and use an access key (then also loopback needs
the key, unless you switched on the loopback exemption, which reopens the local model-management boundary described above).

Command-line output you must treat as a secret: `--show-key` prints the access key and the management key in clear text.

The LAN access key can be one you type (0.1.9) in the app's settings or on `/admin`: 16 to 128 printable ASCII characters
without spaces. It is a single HTTP header token and is checked in constant time like a generated one. Replacing it ends
every `admin` session and the old key at once — there is no overlap window — and the value is never logged, never part of
an error, and never written to `settings.json` (it lives in the operating system's credential store).

## Supported versions

0.1.0 has not been released yet. Once it is, the newest release is the supported one.

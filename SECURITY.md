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
secret (Hugging Face token, gateway key) that leaks into logs, diagnostics bundles or issue reports.

Out of scope: problems that need the attacker to already control your Windows account, the engines Plinth downloads (report
those upstream: llama.cpp, Basalt, Strata, PolyStrata), and the missing Windows code signature of the 0.1.0 installer (known).

## Threat model

Plinth runs as you, on your PC, and opens a local HTTP gateway (`127.0.0.1:17870` by default). Who may do what:

| Who | Inference API (`/v1/...`) | Management API: reads (`/plinth/v1/status`, `/models`, `/metrics`) | Management API: anything that changes something |
|---|---|---|---|
| You (the Windows user who runs Plinth): the app, `plinth.exe` | yes | yes | yes, with your local management token |
| **Another Windows user on the same PC**, or a program running as another account | yes while Remote access is off (any local TCP client can reach loopback; nothing in the request says who sent it) | yes | **no**: `401` without the token, which they cannot read |
| Another program running as you | yes | yes | yes, if it reads your Credential Manager. This is the boundary: a program that already runs as you can do what you can. Out of scope. |
| A web page in your browser (any origin) | only pages on `localhost` / `127.0.0.1`; other origins get `403` | only the app's own origin (`tauri.localhost`) | only the app's own origin, and still with the token |
| A web page on another localhost port (a dev server, a chat web UI) | yes, as before | `403` | `403` |
| Another device on the network | only with Remote access on, and the access key | only with remote management on, and the management key | the same, with the management key. `shutdown` is never remote. |

What the **local management token** is: 32 random bytes created on first start and stored in Windows Credential Manager, which
only your Windows user can read. Stopping the program, unloading or loading a model, changing settings, profiles, auto-load or
running the speed test all need it, also from this PC. It is sent in the header `x-plinth-local-token` by the app and the
command line, never printed, never written to a log, a diagnostics bundle or `settings.json`. The remote access key and the
management key are separate secrets for other devices; the token does not replace them.

What is **not** protected: the inference API on loopback while Remote access is off. Another Windows user on the same PC can
send chat requests to the model you loaded (they use your GPU, they cannot read your files or change your settings). If that
matters on a shared PC, do not leave a model loaded, or turn Remote access on and use an access key (then also loopback needs
the key, unless you switched on the loopback exemption).

Command-line output you must treat as a secret: `--show-key` prints the access key and the management key in clear text.

## Supported versions

0.1.0 has not been released yet. Once it is, the newest release is the supported one.

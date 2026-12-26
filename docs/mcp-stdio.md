# Local MCP stdio entry for `plinth_list_models`

`plinth-desktop.exe --mcp-stdio` is an explicit, opt-in MCP server over
standard input and standard output. It exposes only the built-in,
side-effect-free `plinth_list_models` tool. The local MCP client is configured
by the person to launch this command; Plinth does not edit any client
configuration, user settings or PATH entry for it.

The entry is a special mode of the existing trusted desktop executable. It
starts before Tauri, the single-instance lock, the app id, the gateway and the
engine host. It opens no listener or network port, starts no Tauri window,
gateway or engine, runs no external command, and never writes settings,
credential entries or files in the user's profile.

## Requirements and boundaries

- Start Plinth normally first so the existing local gateway serves
  `http://127.0.0.1:<gateway_port>/v1/models` for the configured profile. The
  stdio process reads that existing snapshot; it does not create a gateway,
  start a model or change configuration.
- The current snapshot read is loopback-only. It uses the existing local
  management proof when a local token is already readable, otherwise a plain
  loopback read. No key is sent to another device; a key-mode gateway that
  requires one fails closed with no model data.
- The real desktop confirmation dialog is implemented on Windows (the same
  platform boundary as the existing BYOK native confirmation). On other
  platforms, or in a session where a desktop prompt cannot be shown, the entry
  fails closed and discloses nothing.
- Only `plinth_list_models` is exposed. There is no shell, external call,
  filesystem write, arbitrary tool execution or default publication grant.

## Configure a local MCP client

Configure the client explicitly with the installed desktop executable and the
single `--mcp-stdio` argument. Windows installs it in the per-user program
folder (`%LOCALAPPDATA%\Programs\Plinth` by default):

```json
{
  "mcpServers": {
    "plinth": {
      "command": "C:\\Users\\<user>\\AppData\\Local\\Programs\\Plinth\\plinth-desktop.exe",
      "args": ["--mcp-stdio"]
    }
  }
}
```

Some clients use a different top-level key or a TOML/UI form; use the same
command and arguments in their stdio-server section. No environment variable
is required for the default profile. `PLINTH_DATA_DIR` selects a throw-away or
alternate profile just as for the app and `plinth` CLI; never commit a real
profile path or configured client file.

The app does not have to be focused, but it must be running with the models
you want visible in the existing gateway. If the snapshot cannot be read or is
not a valid model list, `tools/list` returns an empty tool list and
`tools/call` returns the fixed `Model discovery not authorized` error; no
model data is disclosed.

## What the desktop prompt shows and authorizes

The protocol is newline-delimited JSON-RPC 2.0 on stdin/stdout. On a valid
`tools/list` or `tools/call`, the trusted host shows a real Windows modal
dialog. The dialog names the exact request (`tools/list` or `tools/call`),
the tool (`plinth_list_models`), the canonical arguments (`{}`) and every
model ID and reported input capability that would be disclosed:

```text
工具 / Tool: plinth_list_models
参数 / Arguments: {}
- <model-id> — text, image
- <another-id> — 能力未知 / capabilities unknown
```

The text is built only from the existing publication projection: the same
conservative public-ID filter and recognized `text`, `image`, `audio`, `video`
modalities as `mcp-list-models.mjs`. No snapshot metadata, paths, instance
names, credentials or raw errors appear. Cancel is the default button; the
Confirm button becomes available only after the disclosure is visible to its
end, and the native dialog reads the exact text back before returning.

- On a `tools/list` confirmation the host records explicit publication consent
  for that caller, source and exact approved model IDs (the existing
  generation/snapshot handoff) and the tool becomes visible as MCP metadata.
- Every `tools/call` opens the dialog again with the exact tool, arguments and
  model names/capabilities. Only a confirmed dialog issues the one-shot call
  ticket and consumes it before execution; the same confirmation cannot be
  replayed. A later call asks again.
- If the settings file or gateway snapshot changes while a prompt is open, the
  post-confirmation recheck rejects with the fixed `Configuration changed`
  error and revokes the pending flow; no model data is returned.
- Cancelling the dialog, an unavailable/headless desktop, a closed stdin or a
  configuration change all revoke the host state and disclose nothing. An MCP
  `notifications/cancelled` for the active request stops the prompt and emits
  no response for that request; stdin EOF exits cleanly with no disclosure.

Fixed errors use `invalid_request`-style JSON-RPC codes with constant English
messages and never echo tool arguments, model IDs, snapshot values or
credentials. Supported `initialize` protocol versions are `2024-11-05`,
`2025-03-26` and `2025-06-18`; `ping` returns `{}`.

## Verification

The synthetic checks use no real profile, credential, network service, engine
or user model data:

```text
cargo test -p plinth-desktop --lib mcp_stdio --offline
cargo test -p plinth-desktop --test mcp_stdio_process --offline -- --nocapture
```

The unit tests cover the host contract, conservative projection, one-shot
tickets, cancellation, revocation and preparation failures. The process-level
harness runs the real `serve` loop over stdin/stdout with a synthetic snapshot
and scripted presenter, covering confirmed requests, every-call prompts,
malformed calls, user cancel, unavailable UI, `notifications/cancelled`,
stdin close, configuration change during a prompt, and the real compiled
`--mcp-stdio` executable failing closed without a reachable gateway.

The native dialog itself is compiled on Windows and its template/layout and
readback checks are unit-tested structurally; automated tests do not click a
live Windows dialog or connect a real MCP client, and the native prompt is not
available on Linux. Those are the remaining manual/live verification items.

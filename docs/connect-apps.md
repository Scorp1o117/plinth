# Connect your apps

[简体中文](connect-apps.zh-CN.md) · [README](../README.md)

Every app uses the same address, whichever model is running. For running several models at once there is more in [the command line contract](cli-for-agents.md).

## The address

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

Settings pages of the usual apps: [Cherry Studio](https://cherryai.com.cn/docs/zh-cn/pre-basic/providers/) · [LobeHub](https://lobehub.com/docs/usage/providers) · [Open WebUI](https://docs.openwebui.com/getting-started/quick-start/connect-a-provider/starting-with-openai-compatible) · [Chatbox](https://docs.chatboxai.app/en/guides/providers) · [Cline](https://docs.cline.bot/provider-config/openai-compatible). The hosted web version of an app usually cannot reach an address on your PC; use the desktop version.

## Turn thinking off

A reasoning model (Qwen3 and the templates like it) writes its thinking before the answer. Ask for none with
`"reasoning_effort": "none"`, or `"chat_template_kwargs": {"enable_thinking": false}`; Anthropic's `/v1/messages` takes
`"thinking": {"type": "disabled"}`. The gateway maps them to the field the running engine reads (llama.cpp's chat template);
Strata and PolyStrata take the same fields per request. Basalt lets a request turn thinking off; to turn it on there, name an
effort level such as `"reasoning_effort": "medium"`, because `enable_thinking: true` alone is not read. `GET /health` says what the running engine
does. Details in [`cli-for-agents.md`](cli-for-agents.md).

## Choose another model from a client

By default Plinth runs one model at a time, so choosing a different model in the client
is a switch. When the request names a model whose "Allow auto-load" is on, Plinth stops the running model, loads the
one it names and answers that request with it; `GET /v1/models` lists the models a client may name. It never stops a
model while another request is being answered: that request gets `409 switch_busy` with `Retry-After`, and for the
length of a switch any request for another model gets `409 another_model_loading`, also with `Retry-After`. The switch
can be turned off in the settings ("Switch models when a request asks for another one").

## Several models at once

To keep two or more registered local instances running behind one gateway, write their
definitions with `plinth instance create` (the models and their engine builds must already be installed in that
library), start the gateway in instance mode with `plinth serve --instances`, and start each alias with
`plinth instance start <alias>`; starting one instance leaves the others running. All commands use the same library
(`--library <dir>` or `PLINTH_LIBRARY` if you set one, else the app's library). `GET /v1/models` lists every name that
routes (each instance's alias and optional `model_alias`); put that name in `model` to choose the instance, using the
base URL printed by `plinth serve --instances`. The desktop app keeps its single-workspace-model flow; the full recipe
is in [`cli-for-agents.md`](cli-for-agents.md).

## Two clients at once

Read each instance's routable id from `GET /v1/models` (its `alias`, or optional `model_alias`)
and put that id in each client's `model` field — for example `agent` for one client and `translate` for the other in
the recipe in [`cli-for-agents.md`](cli-for-agents.md). With `"stream":true` both streams can run concurrently. Interrupting or
closing one client cancels only that request: the other stream still finishes with `data: [DONE]`, both instances stay
`loaded:true` in `/v1/models` and `running` in `plinth instance list --json`, and the interrupted alias answers again.
Stopping a whole instance is different: `plinth instance stop <alias>` sets its ids to `loaded:false`, and an SSE
stream already receiving from it can end part-way without `data: [DONE]` — do not treat that as a complete reply.
The 503 `instance_not_running` answer applies to new requests naming it after the stop; the other stream can
continue, the other instance keeps running, and `plinth instance start <alias>` brings the stopped one back.
Do not use `plinth stop` to cancel one request — it stops the gateway. The streaming commands and recovery checks are
in [`cli-for-agents.md`](cli-for-agents.md); they describe the local llama.cpp instances above, not every engine.

## Chat and embeddings at once

A separate embedding instance already loaded in the same gateway (for the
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

Which embeddings clients work, and rerank: [embeddings-gateway.md](embeddings-gateway.md).

## Wrong model ID or endpoint

`loaded:true` in `GET /v1/models` only says the instance is loaded; it does not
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

## One model file, two instance IDs

Two definitions can point at the same model file under different aliases/model
aliases. In the recorded official v0.2.0 local llama.cpp CPU check, `alpha`/`alpha-chat` and `beta`/`beta-chat` both
started from one file; `/v1/models` listed all four IDs `loaded:true` — choose the instance's ID there for each request —
and explicit requests returned response models `alpha-chat` or `beta-chat` with metrics attributed to `alpha` or `beta`.
After `plinth instance stop alpha`, requests naming `alpha`/`alpha-chat` returned 503 `instance_not_running` with alias
`alpha` and were not automatically routed to `beta`; `beta`/`beta-chat` kept answering. Reading the same file does not mean shared memory or zero extra resource
use: these are two engine processes/ports with their own memory/context footprint. This covers official v0.2.0 local
llama.cpp CPU only — not a GPU or all-engine guarantee.

## Restart the gateway

For a non-default library, pass the same `--library <dir>` (or set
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

---
name: plinth-cli
description: Drive plinth.exe from an agent or script: probe this PC, judge and download Hugging Face GGUF models, run one behind a local OpenAI-compatible gateway, benchmark it, read metrics, and stop it. Use when asked to run, serve, test or manage local models with Plinth.
---

# plinth CLI for agents

Full contract (every command, JSON shapes, exit codes, guards): [`docs/cli-for-agents.md`](../../docs/cli-for-agents.md).

## Finding plinth.exe

The Plinth setup installs `plinth.exe` next to the app (`%LOCALAPPDATA%\Plinth` by default) and does not put it on the PATH
unless the person turned on Settings, Command line, "Add plinth to my PATH". Do not assume `plinth` resolves. In PowerShell:

    $plinth = (Get-Command plinth -ErrorAction SilentlyContinue).Source
    if (-not $plinth) { $plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe' }
    & $plinth hw --json

The command line and the desktop app share one `%APPDATA%\Plinth\settings.json` and one library. If the app is open,
`plinth status --json` shows its gateway (`running: true`) and `plinth stop --model-only` unloads its model; `plinth stop`
alone does not close the app and says so. With no `--library` and no `PLINTH_LIBRARY` the commands use the app's library (the `--json` result says so in `library_used`, source `settings`), and `run`, `serve` and `gateway` listen on the app's gateway port on 127.0.0.1 (`--listen` overrides). See "Where plinth.exe is" in the full contract.
## Rules

- Add `--json` to every command. stdout is one JSON object with `"schema": 1` (one object per line for `run`, `serve`,
  `gateway`, `quickstart`, `metrics live`, each with an `"event"`).
- On failure stdout is empty and the last stderr line is `{"schema":1,"error":{"code","params","message"}}`.
- Exit codes: 0 ok, 1 error, 2 a check said no (does not fit, stale, a guard refuses), 3 missing, 4 busy,
  5 cancelled, 6 engine update failed, 64 usage error.
- Nothing reads stdin, except the one confirmation of `plinth library remove` (give `--yes`; without a terminal it refuses)
  and explicit `plinth engine preview --stdin FORMAT`, which reads one custom engine description (at most 16 KiB) only
  on non-interactive stdin and never waits without `--stdin` or on a terminal.
  Start `run` and `serve` in the background; end them with `plinth stop`.
- Before any big write, run the same command with `--dry-run` and read `guards.ok` and `would_write_bytes`.
  Never set or raise `PLINTH_MAX_NEW_BYTES` to get past a refusal. Only `plinth engine prepare` converts; do not run it unasked.

## Recipes

    plinth hw --json                                              # cpu, memory, gpus, volumes (free bytes)
    plinth hub probe OWNER/REPO-GGUF --quick --json               # recommended_variant, variants[].plan.fits
    plinth download OWNER/REPO FILE.gguf --library LIB --dry-run --json   # then again without --dry-run
    plinth run LIB\models\...\FILE.gguf --library LIB --json      # background; wait for the "ready" line
    curl <ready.api_base>/chat/completions -H "Content-Type: application/json" \
         -d '{"model":"<ready.model>","messages":[{"role":"user","content":"hi"}]}'
    # a reasoning model thinks before it answers: add "reasoning_effort":"none" (or
    # "chat_template_kwargs":{"enable_thinking":false}; Anthropic /v1/messages: "thinking":{"type":"disabled"})
    plinth bench run --json                                       # about a minute, needs the running gateway
    plinth metrics live --count 3 --json
    plinth instance create coder --model OWNER/REPO/REV/FILE.gguf --library LIB --json   # a definition; starts nothing
    plinth instance start coder --json                            # through the gateway, which owns the processes
    plinth instance stop coder --json                             # then `instance remove coder`
    plinth status --json                                          # exit 3 when nothing runs
    plinth stop --json                                            # shuts the gateway and its engine down
    plinth cache scan --json                                      # leftovers a cleanup could delete; writes nothing
    plinth cache clean --confirm --json                           # deletes exactly the listed archives and old run folders

`cache clean` never deletes `.part` files, `quarantine/`, a run an instance record says is running or the newest `--keep`
runs. On Windows it also never deletes a file another program has open (an install unpacking its archive, a live run's
log); that open-handle check is Windows-only, so on Linux a run is protected by its instance record and by the newest
`--keep` rule alone, and an installer archive an install is using is not recognised (that install's retry fetches it
again).

`plinth quickstart OWNER/REPO --dry-run --json` shows what a one-shot probe, download, run and chat would write.

## Changed shapes

`models list`, `bench results`, `engine check-updates`, `metrics history` and `hub starters` print an object
(`models`, `results`, `engines`, `rows`, `picks`), not a bare array. `hub probe` keeps its own `"schema": 2`.

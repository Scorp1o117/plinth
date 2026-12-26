# The plinth command for agents and scripts

[中文摘要](cli-for-agents.zh-CN.md)

`plinth` is meant to be driven by Claude Code, Codex, Kiro, shell scripts and people alike. This page is the
contract: what every command prints, how it fails, what it may write, and which guards it keeps. Windows calls the
program `plinth.exe`; on Linux it is `plinth`, installed by the `.deb` as `/usr/bin/plinth`. Both are the same
command with the same flags and the same `--json` shapes.

- **No MCP server in the CLI.** The CLI is the interface; the gateway it starts speaks the OpenAI and Anthropic HTTP APIs. The desktop app has one opt-in stdio entry for `plinth_list_models` (`plinth-desktop.exe --mcp-stdio`, see [mcp-stdio.md](mcp-stdio.md)); it opens no port and starts no CLI server.
- **Only two commands read stdin, and only when explicitly requested or confirming.** `plinth library remove` asks
  `[y/N]` on a terminal unless `--yes` is given; with no terminal it refuses (exit 2) instead of prompting. `plinth engine preview --stdin FORMAT` reads one custom engine description from bounded non-interactive standard input (at most 16 KiB); without `--stdin`, or on an interactive terminal, it exits usage without reading or waiting. Every other
  command never reads stdin: a command that would need confirmation has a flag instead (the guarded commands have `--dry-run`).
- **Output is English.** Text mode is for people and has not changed. Use `--json` (or `PLINTH_JSON=1`) for machines.

Short version for an agent: [`skills/plinth-cli/SKILL.md`](../skills/plinth-cli/SKILL.md).

## Where the plinth command is

The Plinth installer puts the command next to the app. Find it in this order and keep the first hit.

**Windows.** `plinth.exe` in the per-user install folder (`%LOCALAPPDATA%\Plinth` unless the person chose another
folder). Nothing is added to the PATH by default, so an agent should not rely on typing `plinth`.

1. `plinth` itself, when `Get-Command plinth` finds it (the person turned on **Settings, Command line, "Add plinth to my PATH"**, or put it there).
2. The install folder the setup recorded: `(Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)'`, then `\plinth.exe`.
   In PowerShell: `$plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe'`.
3. Windows' own list of programs: `InstallLocation` under `HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Plinth` (it is quoted).
4. The default `%LOCALAPPDATA%\Plinth\plinth.exe`.

**Linux.** The `.deb` installs `/usr/bin/plinth`, which is on the PATH already; the AppImage carries the same binary
inside the package at `usr/bin/plinth` and does not put it on the PATH (its `AppRun` puts `$APPDIR/usr/bin` on the
PATH for the app and the processes it starts, but that mount is gone when the app exits).

1. `command -v plinth` (the `.deb`, or a copy the person put on the PATH).
2. `/usr/bin/plinth` from the `.deb`.
3. Inside an AppImage: extract it once (`./Plinth_<version>_amd64.AppImage --appimage-extract`) and run
   `squashfs-root/usr/bin/plinth`. The AppImage itself runs the desktop app, not the command line.

The desktop app shows the same path in Settings, Command line, with a copy button. Then call it by the full path:
`& $plinth hw --json` on Windows, `/usr/bin/plinth hw --json` on Linux. On Windows the "Add plinth to my PATH" switch
edits only the user's PATH (`HKCU\Environment`), is off by default, and uninstalling Plinth removes the entry again if
the app added it. The app records the exact entry it appended (`HKCU\Software\SC117\Plinth\CliPathEntry`) before it
writes the PATH, and turning the switch off, or uninstalling, removes only that entry: an entry you put there yourself
stays, even when it names the same folder, and every other entry keeps its place. The `.deb` needs no switch: `/usr/bin`
is already searched.

Inside an AppImage there is no switch at all, only a note that says why: the copy the app finds at
`$APPDIR/usr/bin/plinth` lives on a temporary mount that is gone when the app exits, so a PATH entry would name a
folder that no longer exists. Use the `.deb` for a `plinth` on the PATH, or extract the AppImage as above and call the
extracted path.

The CLI and the desktop app are one installation, not two. They read and write the same `settings.json` in the Plinth
data folder (`%APPDATA%\Plinth` on Windows; `$XDG_CONFIG_HOME/Plinth`, else `~/.config/Plinth`, on Linux; `PLINTH_DATA_DIR`
moves both to another folder, for tests and throw-away profiles), and they keep the Hugging Face token and the remote keys
in the same place: the Windows Credential Manager, or the user-only secret files in the data folder on Linux. While the
desktop app is open, its gateway answers on the port in that file (17870 by default), so `plinth status --json` shows the
app's gateway and its model (`running: true`), and `plinth stop --model-only` unloads the app's model. `plinth stop`
without `--model-only` refuses for a gateway the desktop app hosts (it says so, exit 1): the command line does not close
the app.

With no flags the command line also picks up the app's choices, so an agent can run it as it is:

- **Library.** `--library`, else `PLINTH_LIBRARY`, else the library the app uses (`active_library` in that `settings.json`). The
  `--json` result (and the `ready` line of `run`, `serve`) says which one it used: `"library_used": {"path": "...", "source": "flag" | "env" | "settings"}`
  (a command that prints a bare list has no such field). If the app has not picked a library yet, the command fails with a usage error
  (exit 64) that names `active_library` and that file; the command line never makes a library folder by itself. `plinth gateway` keeps its
  history in memory unless `--library` is given.
- **Gateway address.** `plinth run`, `plinth serve` and `plinth gateway` listen on `127.0.0.1:<the app's gateway port>` (17870 unless
  changed in the app); `plinth status`, `stop`, `bench run` and `net` use the same port. A saved bind address is taken over only when it is
  a loopback one: a LAN address saved for remote access is never opened by a command that did not ask for it (pass `--listen` and an access
  key for that). `--listen` and `--url` always win.

While the app's gateway is up on that port, `plinth run` and `plinth serve` cannot start there (the address is taken; the
operating system reports it as already in use). Pass
`--listen 127.0.0.1:<other port>` to get a second gateway, or talk to the app's gateway (`plinth status --json` shows its address).
## The five rules

1. `--json` is a global flag, accepted by every command. `PLINTH_JSON=1` turns it on for the whole session.
2. With `--json`, stdout is **one JSON object** with `"schema": 1`, or for commands that stay up (`run`, `serve`,
   `gateway`, `quickstart`, `metrics live`) **one JSON object per line**, each with an `"event"` name.
3. With `--json`, a failure prints **one JSON object on stderr** and nothing on stdout:
   `{"schema":1,"error":{"code":"model_not_found","params":{"id":"x"},"message":"no model \"x\" in the library"}}`.
   `code` and `params` are the stable message codes of `plinth-core`; `message` is English text for people.
   A plain failure with no code of its own has `code` `invalid_request` and the text in `params.detail`.
4. The exit code follows one table (below), the same for every command.
5. In `--json` mode stderr holds only JSON lines too: `{"event":"progress"|"note",...}` while working, and the error
   object last. Read stdout for the result, the exit code for the verdict, stderr's last line for the reason.

## Exit codes

| Code | Meaning |
|---:|---|
| 0 | done |
| 1 | error: the command failed; with `--json` the reason is on stderr |
| 2 | a check ran and said no: stale stamp, corrupt blob or hash mismatch, model does not fit, `--dry-run` guard refuses, a size/budget guard refuses, `engine adopt` could not confirm the files, a removal without `--yes` where nothing can answer |
| 3 | missing: no stamp, no such model, file, blob or repository, no build, nothing answers at that address |
| 4 | refused because an engine or model is running or loading |
| 5 | cancelled (Ctrl+C or `--cancel-after`) before the work finished |
| 6 | engine update failed; the old build is still active |
| 64 | usage error: unknown flag, missing argument, bad value |

The table is also in `plinth --help`. Numbers are never reused for two meanings.

`plinth instance …` (`docs/instances-v1.md` §7) uses the same numbers, so a script reads the category: **0** done
(including "already running"), **1** the start failed (the launch answered `Failed`, the engine crashed, the port's
owner could not be proven, the gateway could not be asked), **2** a check refused before anything started
(`instance_invalid`, `instance_alias_conflict`, `instance_unreadable`, no installed build of the engine), **3** no such
alias or nothing answers at the gateway, **4** the alias is running/starting and the operation needs it stopped
(`instance_running`, `instance_busy`, `instance_stopping`), **5** Ctrl+C while waiting, **64** a bad flag or value. A
start that is `Blocked` by the engine's own contract is 2 — the alias was never started and the reason is what a person
reads; `Failed` is 1 and carries the engine's text verbatim.

**Changes from the earlier CLI** (scripts that checked the old numbers must follow):

| Case | Before | Now |
|---|---:|---:|
| `engine update` failed (old build kept) | 3 | 6 |
| `engine prepare` cancelled | 3 | 5 |
| `engine import` found no build | 1 | 3 |
| clap usage error (bad flag, missing argument) | 2 | 64 |
| `engine prepare --plan-only` when a guard refuses | 0 | 2 |
| corrupt blob, hash/size mismatch, budget or disk guard refusing a write | 1 | 2 |
| `metrics history` with no history yet, a file or folder that does not exist | 1 | 3 |

Unchanged: `stamp check` 0 fresh / 2 stale / 3 missing, `models fit` 0 positive or uncertain / 2 negative diagnostic, `cas` problems, engine
update/rollback refused because something runs: 4.

## Breaking change in `--json` shapes

A top-level JSON array cannot carry `"schema"`, so these five commands now wrap what they printed:

| Command | Before | Now |
|---|---|---|
| `models list` | `[...]` | `{"schema":1,"models":[...]}` |
| `bench results` | `[...]` | `{"schema":1,"results":[...]}` |
| `engine check-updates` | `[...]` | `{"schema":1,"engines":[...]}` |
| `metrics history` | `[...]` | `{"schema":1,"kind":"requests"\|"resources","rows":[...]}` |
| `hub starters` (with `--json`) | `[...]` | `{"schema":1,"picks":[...],"notes":[...]}` |

Every other command that had `--json` keeps its fields and only gains `"schema": 1`. Without `--json`, `hub starters`
still prints the bare array. The one exception to `"schema": 1` is **`hub probe`**: its report is a versioned file
format of its own and carries `"schema": 2` (it is printed as it is, on stdout, with or without `--json`).

## Command list

"Writes" is what the command may put on disk. "Long" means it can take more than about ten seconds. Nothing is interactive.
`--json` is accepted by all of them; "before" marks the ones that had it before this change.

| Command | Prints with `--json` | Writes to disk | Long | Notes |
|---|---|---|---|---|
| `hash FILE...` | `{files:[{path,bytes,sha256,seconds}]}` | nothing | big files | streaming |
| `cas --root R import FILE...` | `{files:[{path,sha256,bytes,status,warnings}],failed}` | hardlinks into `R` (no data copied; a copy only with `--allow-copy`), index KBs | big files | exit 1 if a file failed |
| `cas --root R list` | `{count,apparent_bytes,blobs:[...]}` | nothing | no | |
| `cas --root R verify [HASH]` | `{ok,checked,bytes,problems}` | nothing | re-reads blobs | exit 2 if a blob is bad |
| `cas --root R gc [--delete]` | `{dry_run,deleted,count,bytes,items}` | deletes unreferenced blobs only with `--delete` | no | dry run by default |
| `cas --root R materialize HASH DEST` | `{...}` | one hardlink | no | exit 3 missing blob, 2 corrupt |
| `manifest check M` | `{ok,id,family,files}` | nothing | no | |
| `manifest plan M --root R` | `{id,bytes_total,bytes_to_fetch,bytes_saved,present,to_fetch}` | nothing | no | |
| `manifest register M --root R` | `{...}` | store index (KBs) | no | exit 3 if a blob is not in the store |
| `stamp write --inputs F --dir D` | `{...}` | `build_stamp.json` (KBs) | no | |
| `stamp check --inputs F --dir D` | `{status,usable,fingerprint,changes,dir}` | nothing | no | exit 0 / 2 / 3 |
| `hw` (before) | `{os,cpu,memory,gpus,volumes,notes,summary,...}` | nothing | seconds | |
| `net` (before) | `{addresses,urls,firewall}` | nothing | no | read-only |
| `status` | the gateway's status plus `running`, `url` | nothing | no | exit 3 when nothing answers |
| `stop [--model-only]` | `{stopped,mode,url,waited_ms}` | nothing | waits up to `--wait-secs` (60) | exit 3 when nothing answers |
| `engine list` (before) | `{engines:[...],hardware}` | nothing | no | |
| `engine caps [--engine E] [--model FILE]` (also `engines caps`) | `{builds:[...]}` | nothing | no | what each installed build can do and what says so; reads `plinth-caps.json` when it is valid, else asks the build in memory and writes no record; exit 3 when `--engine` names an engine with no build |
| `engine import` | `{imported:[...]}` (a batch that skips an incomplete folder or a same version/backend package-shape conflict adds `failed:[...]` and, for shape conflicts, `conflicts:[...]`) | hardlinks of a build into the library, and its `plinth-caps.json` (a few KB) | no | exit 3 when no build is found; exit 1 when a batch item is skipped, while later valid items still import; a single-item refusal keeps its error object on stderr |
| `engine adopt KIND` | `{adopted,files,bytes,dir,fingerprint,...}` | hardlinks + a stamp, and the `plinth-caps.json` of the engine's builds that have none | hashes big files | exit 2 when it cannot confirm |
| `engine install` | `{engine,installed,...}` | **downloads** a build: llama.cpp 0.2 to 0.7 GB; Strata/PolyStrata/Basalt parts, GBs | yes | `--dry-run`, guards. The archives are deleted once the build is in place and checked; an install that failed keeps them, so a retry does not download them again (`cache scan` lists them) |
| `engine check-updates` (before) | `{engines:[...]}` | a small cache file | no | asks GitHub, cached 24 h |
| `engine update E` (before) | the update report | **downloads** a new build beside the old (0.2 to 0.7 GB), smoke test, switch | yes | `--dry-run`; exit 6 failed, 4 busy |
| `engine rollback E` (before) | the rollback report | switches the active-build pointer | no | exit 4 when it runs |
| `engine prepare --engine E GGUF` (a Strata native `.strata` pack is accepted too: its tokenizer is a conversion held to `--max-write-bytes`; the published Basalt native `.basalt` pack is accepted by `--engine basalt` and is not converted) | `{prepared,fingerprint,artifacts,plan,...}` | **converts**: derived files, up to tens of GB (the 35B Strata pack is about 23 GB) | yes | the only command that converts, never automatically; `--dry-run` (= `--plan-only`); exit 5 cancelled |
| `engine get-pack [basalt]` | `{engine,ready,pack{path,model,...},plan,seconds,guards}` | **downloads** the native pack: 34.4 GB, or the 4.17 GB patch when the official base is in the library; writes it into `official/basalt/`, records its digest and adds it to `models/SC117/Qwen4-35B-A3B-abliterated-Basalt/main/` as a model of its own (a hardlink) | yes | `--dry-run` writes nothing; `--patch`/`--base` take local files (the base is still checked against its published SHA-256); exit 2 when a guard refuses, 5 cancelled |
| `run MODEL` | events (below) | a run folder with logs (KBs) | until stopped | `--dry-run` (= `--print-only`) prints the command and writes nothing: it imports no build, reads no model file to hash it, records no digest and converts nothing (see below). A model library `.basalt` entry (the native Basalt pack) is started as it is with `--engine basalt`, never converted |
| `serve` | events (below) | run folders for models it auto-loads | until stopped | |
| `gateway --backend-port P` | events (below) | nothing | until stopped | in front of an engine you started yourself |
| `models list` (before) | `{models:[...]}` | nothing | no | |
| `models auto-load / vision / profile save,delete,default` | `{model,...}` | the model's settings file (KBs) | no | `profile save` replaces the named profile by default; `--merge` keeps omitted fields of an existing profile and changes only the flags given |
| `models projectors`, `models profile list` | `{projectors:[...]}`, `{model,profiles,...}` | nothing | no | |
| `models fit M` (before) | `{report,profile,fits,engine,engine_order}` | nothing | no | exit 0 positive or uncertain, 2 negative diagnostic (check the code) |
| `instance list` | `{instances:[{alias,model_alias,state,port,pid,engine,build,build_actual,build_active,follow_active,model,model_sha256,since,run_dir,queue,last_exit,error,notes}],gateway:{running,told_by,pid,port,url,port_answers}}` | nothing | no | the files under `<library>/instances` merged with what a gateway reports; without one every row is `state:"stopped"`, and a file that cannot be read is a row with `state:"unknown"` and `error`. `build` is the build the file pins (`null` when it follows the active build), `build_actual` the installed build a start would use now, `build_active` the folder `active.json` names. `gateway.told_by` says which proof found the gateway: `lock` (the library's `.gateway.lock` is held, so this library has one, on whatever port it listens), `port` (only the configured port answered, for another library), `none` |
| `instance show ALIAS` | one row of that shape, plus `ready_ms` | nothing | no | exit 3 when no record declares the alias. A pin that is no longer installed has `build_actual:null` and a `notes` sentence; nothing is silently substituted |
| `instance create ALIAS --model ID [--engine E] [--build B\|--follow-active] [--preset P] [--context N] [--devices D] [--extra-arg A]… [--autoload allow\|deny] [--model-alias NAME] [--keep-warm]`, or `--definition FILE` | the created row, plus `created`,`written_by` (`gateway`\|`cli`) | through a running gateway (it answers only after its routing map names the alias); with none, `<library>/instances/<alias>.json` | hashes nothing (a start fills the SHA-256 in) | never starts anything. With no `--build`, the engine's **active** build is pinned (`installed_builds` puts it first); `--follow-active` records that it follows active instead. Exit 2 for a taken alias or `model_alias` (`instance_alias_conflict`, the same words as the route), an invalid record, an engine with no installed build, or a `--build` that is not installed; 3 for a model the library does not hold |
| `instance engine ALIAS [--build B\|--follow-active]` | `{alias,engine,configured,follow_active,build,build_actual,build_active,installed:[{build,version,backend,commit,active}],problem,changed,written_by}` | the build choice, through a running gateway (`POST /plinth/v1/instances/<alias>/engine`); with none, the instance file | no | with no flag it only reports configured vs actual vs active and the installed builds. `--build` takes an installed folder (`b12971-cuda12`) or version; nothing is installed or imported, and a missing/ambiguous build is exit 2 `instance_invalid`. A running instance is exit 4 `instance_running`; an existing pin is never rewritten by an engine update |
| `instance remove ALIAS [--yes]` | `{alias,removed,written_by}` | deletes the record (gateway, else the file) | no | exit 4 `instance_running`: Plinth never stops an instance to delete it; 3 no such alias. `--yes` is accepted for scripts; it never asks |
| `instance start\|stop\|restart ALIAS [--wait-secs N]` | the row, plus `ready_ms` and `operation`; a restart also carries `stop` and `start` | nothing (the gateway owns the run folders) | waits for the publish gate (`start`, `restart`) or the cleanup (`stop`) | exit 3 nothing answers at the gateway (it says so plainly: the gateway process owns the instances), 1 the start failed, 2 a check refused, 5 cancelled |
| `instance logs ALIAS [--lines N]` | `{alias,lines,run_dir,tail,source}` (`source` `gateway` or `disk`) | nothing | no | with a gateway: the current run's tail, read by the gateway; without one: the record's `last_run.run_dir` on disk and a note that nothing is running |
| `instance migrate [--no-hash]` | `{created,alias,state,backup_dir,notes,reason,written_by}` | `instances/default.json` and, first, the copies in `instances/backup-<stamp>/` | hashes the model once unless `--no-hash` | idempotent (the presence of `default.json` is the whole test); nothing to migrate is exit 0 with `reason` set |
| `service list [--settings FILE]` | `{kind:"external_services",services:[{kind:"external",protocol,baseUrl,modelsUrl,local_instance:false}],count,settings}` | nothing | no | explicitly registered external inference service addresses only (not local instances; use `instance list` for those). Readers never contact or probe the addresses |
| `service add --protocol openai\|ollama BASE_URL [--settings FILE]` | `{kind:"external_service",service,added,count,settings}` | `external_services` in `settings.json` (protocol and canonical `baseUrl` only) | no | explicit protocol and http(s) API base; all trailing slashes are stripped once, a bare origin gets `/v1` or `/api`, middle path segments stay as given, and the same canonical pair is idempotent. Metadata only: no networking, probing, forwarding, routing, local instance or key collection. `--settings` (or `PLINTH_SETTINGS`) names another settings file; exit 64 for an invalid protocol/address, without echoing the input |
| `service remove --protocol openai\|ollama BASE_URL [--settings FILE]` | `{kind:"external_service",service,removed:true,count,settings}` | removes one `external_services` entry from `settings.json` | no | canonical protocol/address must match; nothing is stopped or contacted; exit 3 when no registration matches |
| `models mtp-check [M] [--hash]` | `{models:[{path,state,...}]}` | nothing; `--hash` reads a candidate once and records its SHA-256 | a 12.9-40.5 GB read with `--hash` (the pinned tiers' shards), otherwise seconds | `state`: `old`, `up_to_date`, `unknown` (no digest yet) or `not_ours`; the pinned table holds the 11 verified tiers (9 UD, 2 GSQ-RCO, pinned to their repository HEADs); without `M` it searches the library's model folders, including a model imported from another volume (its folder holds the manifest and `plinth.import.json`, its bytes stay where the user keeps them, and `path` is that file) |
| `models mtp-upgrade M [--in-place]` | `{dry_run,plan}` | nothing (the plan); with `--yes` the patch download and the patched shard | minutes | downloads the patch (charged to `PLINTH_MAX_NEW_BYTES`), verifies it and the result, and replaces the shard atomically (or patches in place with a journal; `--in-place` is refused for a file with more than one hard link - a model linked to the content store - which may only take the safe route; the upgrade holds the model's lock file - named after the file's volume and file number, in the user's local app-data `Plinth\locks`, so the same file through another library still has one lock; a lock file nobody holds is removed by the sweep on the next start, and a held one is never touched - and a model that is loading or running refuses it and it refuses a start, in this CLI and in the app); without `--yes` nothing is written |
| `autoload show / set` | `{timeout_secs,idle_unload_minutes,allow_remote}` | `autoload.json` (KBs) | no | |
| `bench run` (before: results only) | the result object | one result file (KBs) | about a minute | needs a running gateway; the model must be loaded |
| `bench results` (before) | `{results:[...]}` | nothing | no | |
| `metrics live` (before) | one sample per line | nothing | until Ctrl+C or `--count N` | |
| `metrics history` (before) | `{kind,rows:[...]}` | nothing | no | exit 3 if there is no history |
| `library remove ID [--delete-source] [--yes]` | the plan (what goes, what stays, the space), then the outcome | the model folder (manifest, sidecar and the links Plinth made) and the store blobs no manifest references; with `--delete-source`, the manifest's own source files go to the system trash (the Recycle Bin on Windows, the freedesktop trash on Linux) | the plan is cheap; deleting is a few renames | `ID` is `<owner>/<repo>@<revision>` as the library lists it, `<owner>/<repo>/<revision>`, or a file id from that folder. A model that is loading or running is refused (exit 4, stop it first). Without `--yes` it asks on a terminal and refuses elsewhere (exit 2). `--delete-source` is off by default, lists the exact files and their total, and moves them to the trash one at a time: a file the trash cannot take stops the removal and is named (`lib_recycle_failed`), and nothing is ever deleted for good. Only the sources the manifest records are touched, never the rest of the folder and never a file another model imports; blobs another manifest references stay. The app's saved current model and tutorial choice are cleared when they name it (`cleared` lists them) |
| `download REPO FILE` | `{...}` events on stderr, result on stdout | **downloads** the file (size of the model) into the library store | yes | `--dry-run` asks the size and checks the guards, writes nothing |
| `library import FOLDER [--all] [--only NAME ...]` | the scan (one entry per model the folder holds) and, with a choice, the import reports | hardlinks into the library | big folders | never copies, never modifies the folder. A folder that holds weights itself is one model, as before. A parent folder that holds several models is listed first (name, file count, size, format): import every one with `--all`, or pick with `--only <name>` (the candidate id `local/<folder>`, its folder name or its path below FOLDER; repeatable). With no flag and several models it lists them and imports nothing (exit 0); `--all` together with `--only` is a usage error (64), and so is a name that matches no candidate. A folder with more than 20,000 files is refused with `import_too_big` (exit 1) instead of being walked |
| `quickstart REPO` | events (below) | downloads at most `--max-gb` (default 2) and a run folder | minutes | `--dry-run` probes and checks the guards |
| `hub probe REPO` | the probe report (`schema` 2) | nothing (or the `--out` file, KBs) | seconds | reads headers only. `--source auto\|hf\|modelscope` chooses the registry; `modelscope:owner/name`, `modelrepo:owner/name` and `https://modelscope.cn/models/...` name it in the address |
| `hub search QUERY` | `[{id,downloads,likes,is_gguf,...,source}]` | nothing | seconds | searches GGUF repositories; `--source auto\|hf\|modelscope`, `--limit`, `--sort`. Chinese queries work on both registries |
| `hub catalog` | `{out,entries,listed,failed,coverage,failures,...}` | `catalog.json` (about 300 KB) | minutes | reads headers only |
| `hub starters CATALOG` | `{picks,notes}` | nothing | no | |
| `cache scan [--keep N]` | `{library,keep,scan,writes_nothing,deletable_bytes,archives{count,bytes,items},runs{count,bytes,items},runs_in_use,unfinished_downloads}` | nothing | no | read-only: the installer archives an engine install or update left in `downloads/`, and the `runs/*` folders older than the newest `--keep` (default 20, the newest run is always kept). `unfinished_downloads` names the `*.part` files, which are never listed. On Windows a file another program has open is not listed either (an install unpacking its archive, a live run's log); that check cannot answer on Linux, where only an instance record and the newest `--keep` runs protect a run |
| `cache clean [--keep N] --confirm` | `{deleted{archives,archive_bytes,runs,run_bytes},freed_bytes,failed}` | deletes the paths `cache scan` listed | no | without `--confirm` nothing is deleted (exit 2, `cache_needs_confirm`). Never a `.part`/`.part.json` file, never `quarantine/`, never a run an instance record says is `running`/`starting`/`stopping`, never the newest `--keep` runs. On Windows not a file another program has open either; the open-handle check is Windows-only (`open_by_another_program`, the same limit as `process_alive`), so on Linux a run is protected by its instance record and by the newest `--keep` rule alone, and an installer archive an install is using is not recognised (its retry fetches the file again). Exit 1 when a path could not be deleted (`failed` names it) |

## Engine preview example / 引擎预览示例

`plinth engine preview --stdin FORMAT` takes **one custom engine description**: the PEC `engine` object with `schema`, `contract`, `engine_id`, `executable`, `args` and `formats`. It does **not** take the whole authoring package from `tools/engine-package/firefly.json` (the outer `id`, `version`, `name`, `kind`, `schemaVersion`, `engine` envelope) or a local profile. Piping the whole package is rejected as an invalid description; pass only its `engine` object, which is what `python3 -I -B tools/engine-package/author.py pec < tools/engine-package/firefly.json` prints. The JSON below is that description, is pure ASCII, uses only the fictional portable path `bin/firefly` and typed placeholder slots, and names no secret or local path. Both snippets keep it in single quotes (no interpolation of `{model}` or `{port}`); a pipe adds only its trailing line ending (LF in Bash, LF or CRLF in PowerShell), which the JSON parser accepts as whitespace. Being ASCII, it is unchanged by PowerShell's ASCII/UTF-8 native-pipe encoding or Bash's UTF-8.

`plinth engine preview --stdin FORMAT` 只接收**一个自定义引擎描述**，即 PEC 的 `engine` 对象（`schema`、`contract`、`engine_id`、`executable`、`args`、`formats`）。它**不接收** `tools/engine-package/firefly.json` 的完整作者包（外层 `id`、`version`、`name`、`kind`、`schemaVersion`、`engine` 外壳），也不接收本地 profile；直接输入整包会被当作非法描述拒绝。只传其中的 `engine` 对象，也就是 `python3 -I -B tools/engine-package/author.py pec < tools/engine-package/firefly.json` 的输出。下面的 JSON 就是该描述，全部为 ASCII，仅使用虚构的相对路径 `bin/firefly` 和类型化占位槽，不含秘密或本机路径。两段示例都用单引号保留原文（不展开 `{model}` 或 `{port}`）；管道只可能追加所在平台的行尾（Bash 为 LF，PowerShell 为 LF 或 CRLF），JSON 解析器会把它当作空白接受。由于是 ASCII，PowerShell 的 ASCII/UTF-8 原生管道编码与 Bash 的 UTF-8 都不会改变内容。

**PowerShell (single-quoted here-string; ASCII-only JSON):**

```powershell
$description = @'
{"schema":1,"contract":"plinth.engine/v1","engine_id":"firefly-demo","executable":"bin/firefly","args":["--model-path","{model}","--server-port","{port}","--bind","{loopback}","-c","{context}","-ngl","{gpu_layers}"],"formats":["gguf","strata_pack"]}
'@
$description | plinth engine preview gguf --stdin --json
$description | plinth engine preview basalt_pack --stdin --json
```

**Bash / POSIX shell (`printf` sends the single-quoted JSON and a newline):**

```bash
description='{"schema":1,"contract":"plinth.engine/v1","engine_id":"firefly-demo","executable":"bin/firefly","args":["--model-path","{model}","--server-port","{port}","--bind","{loopback}","-c","{context}","-ngl","{gpu_layers}"],"formats":["gguf","strata_pack"]}'
printf '%s\n' "$description" | plinth engine preview gguf --stdin --json
printf '%s\n' "$description" | plinth engine preview basalt_pack --stdin --json
```

Both commands exit 0; `--format gguf` and `--format basalt_pack` are equivalent to the positional format. For `gguf`, the `--json` object has `"schema":1`, `"format":"gguf"`, `"declared":true`, `"support":"unknown"`, `"unknown":true`, `"evidence":"no independent build evidence"`, `"trust":"external"`, `"loadable":false`, `"slots":["model","port","loopback","context","gpu_layers"]`, `"fixed_args":5`, `"authorized":false`, `"executed":false`. `slots` lists only the built-in typed slot names present; `fixed_args` is the number of fixed flag pairs, never raw flags, values, paths, environment or names. For the unlisted `basalt_pack`, the same fields appear with `"format":"basalt_pack"` and `"declared":false`; it is an unknown preview, not a failure and not a compatibility `no`. The preview never authorizes, loads or executes the engine, never reads `bin/firefly`, and does not touch a library or the network.

两条命令都以 0 退出，位置参数格式也可等价写成 `--format gguf`、`--format basalt_pack`。查询 `gguf` 时，`--json` 对象包含 `"schema":1`、`"format":"gguf"`、`"declared":true`、`"support":"unknown"`、`"unknown":true`、`"evidence":"no independent build evidence"`、`"trust":"external"`、`"loadable":false`、`"slots":["model","port","loopback","context","gpu_layers"]`、`"fixed_args":5`、`"authorized":false`、`"executed":false`；`slots` 只列出描述中出现的现有内建类型化槽位名，`fixed_args` 是固定参数对的数量，绝不输出原始参数、值、路径、环境或名称。查询未声明的 `basalt_pack` 时，同样字段变成 `"format":"basalt_pack"`、`"declared":false`。未声明只是未知预览，不是失败，也不是“不支持”的结论；预览从不授权、加载或执行引擎，不读取 `bin/firefly`，也不访问模型库或网络。

## Leftovers a cleanup may delete (0.1.9)

    plinth cache scan --json                  # what a cleanup would delete; nothing is written or deleted
    plinth cache clean --confirm --json       # deletes exactly that list, and nothing else
    plinth cache clean --keep 5 --confirm     # keep the five newest run folders instead of twenty

A scan lists the installer archives in `<library>/downloads/` that nothing is using and the `runs/<stamp>-<engine>`
folders older than the newest `--keep`. `clean` deletes exactly that list: an unfinished download (`*.part`),
`quarantine/`, a run an instance record says is running and the newest `--keep` run folders are never touched, and on
Windows neither is a file another program has open (an install unpacking its archive, a live run's log).
**That open-handle check is Windows-only**, the same platform limit `process_alive` has: on Linux a run is protected by
its instance record and by the newest `--keep` rule alone, so a run no record names can be listed, and an installer
archive an install is using is not recognised (that install's retry fetches the file again). The app's Settings, Storage
page keeps its own cleanup of store blobs and unfinished derived folders; neither is touched here.

## Recipes

Each recipe uses `--json`; read the exit code first. The example paths are Windows (`D:\Plinth`); on Linux the same
flags take a `/`-style folder, for example `--library ~/Plinth`.

**Instances: several models on one gateway (0.1.9).**

The models and a build of their engine must already be installed in the library (`plinth models list` and
`plinth engine list`); `plinth instance create` writes definitions and installs or starts nothing. Create two
definitions, start one instance-mode gateway and keep it running, then start both aliases in another terminal. All
commands below use the same library: `--library <dir>` or `PLINTH_LIBRARY` when you set one, else the library the app
uses — pass the same `--library` to `serve` and every `instance` command if you use a non-default library. A library
has one such gateway, and starting one instance never stops another.

    plinth instance create agent --model Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf --json       # definition only; starts nothing
    plinth instance create translate --model Qwen/Qwen3-1.7B-GGUF/main/Qwen3-1.7B-Q8_0.gguf --json
    plinth serve --instances                           # keep running; the gateway owns the instance processes
    # in a second terminal (the same --library if you pass one):
    plinth instance start agent --json
    plinth instance start translate --json             # both run at once; neither stops the other
    plinth instance list --json                       # state, port, alias and model_alias of each row
    # set GATEWAY_URL to the base URL printed by `plinth serve --instances` (e.g. http://127.0.0.1:17870):
    GATEWAY_URL='<gateway-url>'
    curl -s "$GATEWAY_URL/v1/models"                    # every name /v1 routes: each alias and model_alias
    curl -s "$GATEWAY_URL/v1/chat/completions" -H 'Content-Type: application/json' \
      -d '{"model":"agent","messages":[{"role":"user","content":"hi"}]}'
    curl -s "$GATEWAY_URL/v1/chat/completions" -H 'Content-Type: application/json' \
      -d '{"model":"translate","messages":[{"role":"user","content":"hi"}]}'
    plinth instance stop translate --json
    plinth instance stop agent --json
    plinth instance remove translate --json            # a running one is refused (exit 4): stop it first

`GET /v1/models` lists every routed ID (each instance's `alias` and optional `model_alias`) and nothing else; put one
of those names in `model` on `/v1/...` to route by name, or use `/i/<alias>/v1/...` to fix the instance by path.

**Checking two streaming clients (local llama.cpp instances).**

Use the `id` printed by `/v1/models` as `model` in each client. Run the two calls in separate terminals with the same
`GATEWAY_URL`; when both run to completion, each prints `data:` chunks and finishes with `data: [DONE]`:

    curl -N -s "$GATEWAY_URL/v1/chat/completions" -H 'Content-Type: application/json' \
      -d '{"model":"agent","stream":true,"max_tokens":64,"messages":[{"role":"user","content":"Count from 1 to 40, separated by spaces."}]}'
    curl -N -s "$GATEWAY_URL/v1/chat/completions" -H 'Content-Type: application/json' \
      -d '{"model":"translate","stream":true,"max_tokens":64,"messages":[{"role":"user","content":"Count from 1 to 40, separated by spaces."}]}'

Interrupt or close one client mid-stream: only that request is cancelled (it gets no final `[DONE]`); the other keeps
receiving chunks to `[DONE]`. Check recovery with `curl -s "$GATEWAY_URL/v1/models"` (both instances' ids still
`loaded:true`) and `plinth instance list --json` (both still `running`); the cancelled alias answers a new request.
To stop a whole instance instead, run `plinth instance stop agent --json` (or `translate`): its ids become
`loaded:false`, and an SSE stream already receiving from it can end part-way without `[DONE]` — do not treat that as a
complete reply. The 503 `instance_not_running` answer applies to new requests naming it after the stop; the other
stream can continue and the other instance keeps running; restart only that alias with
`plinth instance start agent --json` when needed. Do not use `plinth stop` to cancel one client request — it stops the
gateway itself. These steps cover the two local llama.cpp instances above, not every engine.

**Using a loaded embedding instance alongside two chat streams (local llama.cpp instances).**

A separate instance configured for embeddings (`launch.embedding: true` in its llama.cpp definition) must already be
loaded; take its actual `id` from `GET /v1/models` (its `alias`, or optional `model_alias`). While the two chat streams
above are still receiving chunks, send this minimal request to the same local gateway:

    curl -s "$GATEWAY_URL/v1/embeddings" -H 'Content-Type: application/json' \
      -d '{"model":"embed","input":"Plinth three-way overlap check"}'

Replace `embed` with the embedding instance's printed `id`; the recorded check used `embed`, returned HTTP 200 JSON
with the vector in `data[0].embedding` and the response `model` naming that instance, and produced a 768-element vector
for the EmbeddingGemma Q3_K instance. The length is that model's own dimension, not a fixed constant; check
`data[0].embedding` is an array and judge success from the status/model, not from a hardcoded length. Both chat streams
still reach `[DONE]`, and `/v1/models` keeps all three instances' ids `loaded:true`. Three loaded instances are only
co-resident; actual concurrency is the overlap of the active chat streams with this embedding request. Support and
dimensions belong to the engine/model; this was verified on the local llama.cpp CPU instances above, not every engine
or GPU, and it makes no speed or autonomous-orchestration claim.

**Mismatched model ID and endpoint (local llama.cpp instances, official v0.2.0 checks).**

`loaded:true` in `GET /v1/models` only means the instance is loaded; it does not guarantee support for the endpoint you
call. Pick the actual `id` by purpose: a chat instance for `/v1/chat/completions`, an embedding instance for
`/v1/embeddings`. If the gateway returns an explicit error, compare the `model` you sent and the endpoint with
`/v1/models` and the instance's configured purpose, then retry the corrected pair on the same gateway. In the two
measured requests that explicitly named a model ID, the request was not automatically forwarded to another instance;
no promise is made that internal aliases or downstream response IDs stay unchanged. In the recorded checks,
`model:"embed"` on `/v1/chat/completions` returned HTTP 500 `server_error` and `model:"qwen25"` on
`/v1/embeddings` returned HTTP 501 `not_supported_error`. Those are
observations on the verified local llama.cpp CPU instances, not universal status codes or retry guarantees; error text
and behavior depend on the engine/model. Retrying with the matching model/endpoint pair succeeded on the same gateway.

**Same model file under two instance IDs (local llama.cpp instances, official v0.2.0 check).**

Two definitions can use the same library model id with different aliases/model_alias values. In the recorded check,
`alpha`/`alpha-chat` and `beta`/`beta-chat` both started from that one file; `/v1/models` listed all four IDs
`loaded:true` — pick the instance's ID there for each request — explicit chat requests returned response model
`alpha-chat` or `beta-chat`, and metrics attributed each request to `alpha` or `beta`. After `plinth instance stop alpha`,
requests naming `alpha` or `alpha-chat` returned 503 `instance_not_running` with alias `alpha` — never automatically
rerouted to `beta` — while `beta`/`beta-chat` still
answered 200 with model `beta-chat`. The same file does not mean shared memory or zero extra resource use: these are two
engine processes/ports with their own memory/context footprint. This was observed on the official v0.2.0 local
llama.cpp CPU instances above, not a GPU or all-engine guarantee.

**Restarting the gateway normally (local llama.cpp CPU, official v0.2.0 check).** For a non-default library, pass the
same `--library <dir>` (or set `PLINTH_LIBRARY`) to every `plinth instance` command; `plinth stop` uses the gateway URL
instead. Stop each instance normally, then stop the gateway: `plinth instance stop alpha --library <dir>`,
`plinth instance stop beta --library <dir>`, `plinth stop --url http://127.0.0.1:<gateway-port>`. Start
`plinth serve --instances --library <dir> --listen 127.0.0.1:<gateway-port>` in the foreground and run the next
commands in another terminal. Before manually starting any instance, the same library still lists the definitions
and aliases; `/v1/models` shows `alpha`, `alpha-chat`, `beta`, `beta-chat` all `loaded:false`, and requests naming any
of them return 503 `instance_not_running` with alias `alpha` or `beta` and are not routed to the other instance. Then
explicitly start only one: `plinth instance start alpha --library <dir>`. In the recorded check,
`alpha`/`alpha-chat` became `loaded:true` and answered, while `beta`/`beta-chat` stayed `loaded:false` and `beta`
stayed stopped (503 with alias `beta`). This covers only the normal stop-all-instances-then-gateway restart above, not
restarting a gateway while instances run, crash recovery, or other engines' automatic behavior.

While a gateway answers, `create`, `remove` and `migrate` are commands to it and return only after it has rebuilt its
routing map (`docs/instances-v1.md` §4.1), so a request naming the new id issued afterwards is routed, never
`model_not_found`. With no gateway they write the files under `<library>/instances` and say that nothing routes until
the next gateway start; `start`, `stop`, `restart` then answer "nothing is running" (exit 3) instead of starting an
engine themselves, and `logs` reads the last run's folder.

**External inference services: explicit address registration only.**

`plinth service` records the addresses of external inference services you name yourself; it does not discover, contact,
probe, forward to, start or route them, and it does not read or collect a key. These entries are not local Plinth
instances (those remain `plinth instance list`): the desktop shows the same list in Settings -> Network under
"External inference services", and the CLI and app share the same `settings.json` (`--settings` or `PLINTH_SETTINGS`
selects another file).

    plinth service add --protocol openai https://api.example.invalid/v1 --json
    plinth service add --protocol ollama http://127.0.0.1:11434 --json
    plinth service list --json                         # kind: external; local_instance: false
    plinth service remove --protocol ollama http://127.0.0.1:11434 --json

Each `--json` service row carries `protocol`, canonical `baseUrl` and the derived `modelsUrl`; nothing fetches that
`modelsUrl` at registration or list time. `--protocol` is required and is never inferred from the address.

**Self-managed local service example: Magnitude on `/inference/v1` / 自管本机服务示例：Magnitude 的 `/inference/v1`**

Suppose the person runs Magnitude on this computer themselves and its local OpenAI-compatible API base is
`http://127.0.0.1:10100/inference/v1` (Magnitude's documented local default; see
[Magnitude's API overview](https://github.com/magnitudedev/magnitude/blob/440ae4c78f68e778e2544e4ada1cc71273aa879c/docs/api/overview.mdx)).
Registering it is only an address record, not a claim that Plinth supports, hosts, starts, stops, forwards to or
manages Magnitude:

    plinth service add --protocol openai http://127.0.0.1:10100/inference/v1 --json
    # baseUrl:   http://127.0.0.1:10100/inference/v1
    # modelsUrl: http://127.0.0.1:10100/inference/v1/models

Registering a service is the user's own decision: this document does not run the command for you. `--protocol` is
required and `BASE_URL` is the positional argument; `--settings FILE` or `PLINTH_SETTINGS` selects another settings
file. A URL with a path keeps that path: `/inference/v1` is preserved (not replaced by the bare-origin default `/v1`),
trailing slashes are removed, and `/models` is appended to derive `modelsUrl`. `plinth service add` writes only
`{protocol, baseUrl}` under `external_services` in `settings.json`; it creates no local instance, stores no key,
does not enable LAN or remote access, and contacts nothing. `service list --json` also reports only the stored
protocol, canonical `baseUrl` and derived `modelsUrl` (`local_instance: false`).

To use the service, a client points its OpenAI base URL directly at `http://127.0.0.1:10100/inference/v1` (Magnitude's
documented chat path is `/inference/v1/chat/completions`), not at Plinth's gateway; Plinth's gateway does not forward
to or route registered external services. The request's model ID comes from the service's own model list,
`GET http://127.0.0.1:10100/inference/v1/models` (`data[].id`): Magnitude's documentation says to use the exact `id`
from that response and that display names are not accepted, and describes its own IDs as `hf:<owner>/<repo>/<file>` or
`local:<name>-<quant>:<hash>`
([custom models](https://github.com/magnitudedev/magnitude/blob/440ae4c78f68e778e2544e4ada1cc71273aa879c/cli/src/agent-docs/topics/custom-models.md)).
Plinth does not fetch that list or store the ID; this example has not been tested against a live service, and
registering the address promises no compatibility, model support, memory or VRAM use, hosting, routing or forwarding.

假设用户自己在这台电脑上运行 Magnitude，其本机 OpenAI 兼容 API 基址为 `http://127.0.0.1:10100/inference/v1`
（Magnitude 文档中的本机默认地址，见 [Magnitude API 概览](https://github.com/magnitudedev/magnitude/blob/440ae4c78f68e778e2544e4ada1cc71273aa879c/docs/api/overview.mdx)）。
登记它只是一条地址记录，不代表 Plinth 支持、托管、启动、停止、转发或管理 Magnitude：

    plinth service add --protocol openai http://127.0.0.1:10100/inference/v1 --json
    # baseUrl:   http://127.0.0.1:10100/inference/v1
    # modelsUrl: http://127.0.0.1:10100/inference/v1/models

是否登记该服务由用户自行决定：本文档不会代为运行该命令。`--protocol` 必填，`BASE_URL` 是位置参数；
`--settings FILE` 或 `PLINTH_SETTINGS` 可指定另一个设置文件。带路径的地址会保留该路径：`/inference/v1` 原样保留
（不会被裸源默认的 `/v1` 替换），尾部斜杠被去掉，再追加 `/models` 派生 `modelsUrl`。`plinth service add` 只在 `settings.json` 的
`external_services` 下写入 `{protocol, baseUrl}`；不创建本地实例、不保存密钥、不开启局域网或远程访问，也不连接任何地址。
`service list --json` 同样只报告已存的协议、规范 `baseUrl` 和派生的 `modelsUrl`（`local_instance: false`）。

要使用该服务，客户端直接以其为 OpenAI 基址（`http://127.0.0.1:10100/inference/v1`，Magnitude 文档中的聊天路径为
`/inference/v1/chat/completions`），而不是连接 Plinth 的网关；Plinth 网关不会转发或路由到已登记的外部服务。
请求中的模型 ID 来自该服务自己的模型列表 `GET http://127.0.0.1:10100/inference/v1/models`（`data[].id`）：
Magnitude 文档要求使用该响应中的精确 `id`、不接受显示名，并说明它自己的 ID 形如 `hf:<owner>/<repo>/<file>` 或
`local:<name>-<quant>:<hash>`
（[自定义模型](https://github.com/magnitudedev/magnitude/blob/440ae4c78f68e778e2544e4ada1cc71273aa879c/cli/src/agent-docs/topics/custom-models.md)）。
Plinth 不会获取该列表，也不保存模型 ID；本例未在真实服务上实测，登记地址不承诺兼容性、模型支持、内存或显存占用、托管、路由或转发。

**Probe this PC.**

    plinth hw --json                       # exit 0; cpu, memory, gpus[], volumes[] (free bytes per drive)
    plinth net --json                      # LAN addresses, DNS, a TCP/HTTP check of the gateway port, and the firewall state where it can be read

`plinth net` reports `addresses`, `urls` and `firewall` on both platforms. On Windows `firewall` is the Windows
Firewall state (and the `netsh` command that adds the rule). On Linux there is no `netsh` and no rule list a standard
user can read, so `firewall` is `{"supported": false, "code": "unsupported_on_this_platform", ...}` with a `detail`
that says what to do instead, and the same object carries `platform`, `addresses_probe` (`ip`; `code` `missing_tool`
when iproute2 is not installed), `dns` (`resolvectl` or `/etc/resolv.conf`; `code` `missing_tool` when neither answers)
and `gateway` (a real check: `tcp` and `http_status` against `127.0.0.1:<port>`). A field that could not be obtained
says so; no Windows command is printed on Linux.

**Judge a Hugging Face repository without downloading it.**

    plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json
    # report.recommended_variant, report.variants[].plan.fits, .plan.vram_bytes, .plan.ram_bytes, .plan.context
    plinth hub starters catalog.json --json   # picks for this PC from a catalog made by `hub catalog`

**Judge or search a ModelScope repository.** An explicit address is never redirected to a Hugging Face
repository of the same name; `source` in the report and in every search hit says which registry answered.

    plinth hub search "千问 GGUF" --source modelscope --limit 5 --json
    plinth hub probe modelscope:Qwen/Qwen2.5-0.5B-Instruct-GGUF --quick --json
    plinth hub probe https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF --quick --json

**Download.** Check first. The dry run asks the server for the size and hash and checks free space and the disk budget.

    plinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --library D:\Plinth --dry-run --json
    plinth download <repo> <file> --modelscope-endpoint https://modelscope.cn   # honour the settings source order
    # exit 0: would_write_bytes, guards.ok true.  exit 2: a guard refuses (guards.disk / guards.budget say which)
    plinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --library D:\Plinth --json

**Run a model and call the gateway.** `run --json` prints a `ready` line when the gateway answers. Read `api_base`
and `model` from it; keep the process running (start it in the background).

    plinth run D:\Plinth\models\Qwen\Qwen3-0.6B-GGUF\main\Qwen3-0.6B-Q8_0.gguf --library D:\Plinth --json
    # stdout line 2: {"schema":1,"event":"ready","url":"http://127.0.0.1:17870","api_base":".../v1","model":"...","pid":123,"port":17870,...}
    curl http://127.0.0.1:17870/v1/chat/completions -H "Content-Type: application/json" \
         -d '{"model":"<ready.model>","messages":[{"role":"user","content":"Say hi"}]}'

**Turn thinking off for a request.** A reasoning model (Qwen3/Qwen3.8 and the templates like it) writes its reasoning
before the answer. Three request fields ask it not to, and the gateway accepts all of them and writes the one the running
engine reads:

| What you send | Which API | What it means |
|---|---|---|
| `"reasoning_effort": "none"` | OpenAI chat completions | no reasoning (`minimal`, `low`, `medium`, `high` ask for it) |
| `"chat_template_kwargs": {"enable_thinking": false}` | OpenAI chat completions | no reasoning — the chat template's own switch |
| `"thinking": {"type": "disabled"}` | Anthropic Messages (`/v1/messages`) | no reasoning (`"enabled"` asks for it) |
| `"enable_thinking": false` (top level) | both | no reasoning, as some vLLM clients send it |

A field spelled out is never second-guessed: `chat_template_kwargs` wins over `reasoning_effort`, and a request that says
nothing keeps the engine's own default. Nothing is added to a body that did not ask for anything (an agent's request is
forwarded byte for byte), and the client's other fields are left as they were.

What each engine can honour:

- **llama.cpp** — yes, per request: the gateway writes `"chat_template_kwargs": {"enable_thinking": false}` (merged with
  any the client sent), which llama.cpp hands to the model's Jinja chat template; the same field Plinth's own chat sends.
  A template without such a switch ignores the key, so the answer simply still has reasoning. llama.cpp's server also
  reads `reasoning_effort` (`none`/`off` disables reasoning after the template switch), so the gateway removes a
  disabling word (`none`/`off`/`disabled`/`false`) beside an explicit ask for thinking. It never rewrites any other
  `reasoning_effort` value the client gave — a level, a word the gateway does not recognize, or a client's own level
  beside a more specific off field — so an explicit effort is never silently replaced by a default.
- **An attached backend of unknown engine** (`plinth gateway --backend-port`, `engine = None`) — the gateway writes
  the template switch above, because it is the common denominator, but it does not remove or rewrite a client's own
  `reasoning_effort`: that server may be Basalt, whose frontend lets an off field win over an on field, so removing an
  off word would lose the client's off switch. Conflicts among the client's own fields stay the server's own call.
- **Strata, PolyStrata** — yes, per request: their control server reads `chat_template_kwargs.enable_thinking` and
  `reasoning_effort` itself, and the gateway writes both, saying the same thing (an engine's own reading of `none` beside the
  template switch); a request that asks for thinking gets `enable_thinking: true`, and a loose `reasoning_effort` the server
  maps to "off" is removed rather than left contradicting it. The level in the start's run config (`reasoning_effort: "none"`,
  below) only applies to a request that names neither field.
- **Basalt** — the start sets the level for a request that names none: the model entry's `reasoning-effort` in the config `plinth run` writes is `none` while the switch below is on and absent while it is off, so the pack's own template decides otherwise. In the pinned Basalt v0.7.1, `serve/frontend.py::openai_to_messages` reads a client's `reasoning_effort` (or `chat_template_kwargs.reasoning_effort`) and passes it to `serve/service.py::Service.thinking_kwargs` ahead of that launch level, so an explicit effort the client writes is kept and wins; the gateway never rewrites it. Basalt v0.7.1 reads `chat_template_kwargs.enable_thinking` only as an off switch: `false` disables reasoning, while `enable_thinking: true` is ignored and cannot lift the launch `none`. It has no neutral per-request "think on" switch (only an explicit effort level or a reasoning budget enables reasoning there), so the gateway carries an explicit **off** ask spelled outside that field (`thinking: {"type": "disabled"}`, top-level `enable_thinking: false`, or an Anthropic `thinking` object dropped by the `/v1/messages` translation) into `chat_template_kwargs.enable_thinking: false`, and leaves an ask for thinking in those spellings untouched rather than inventing a strength; with the Settings switch on, such an ask still gets the launch `none` (name an explicit `reasoning_effort` level to ask for reasoning). Conflicts among the client's own fields stay Basalt's own precedence (`openai_to_messages` lets an off field win over an on field). On Basalt's native `/v1/messages` route its own Anthropic parser reads `thinking` directly (`disabled`, or `budget_tokens` for a level); the translated route drops that object, so only its off ask is carried there.

`GET /health` says what the gateway in front of the running engine does: `{"thinking": {"per_request": true|false,
"off_by_default": true|false}}`.

**Settings, `api`.** The desktop app's Settings page has one switch for outside clients, off by default: *API requests ask
for no thinking*. Off (the default), only a request that asks gets no reasoning. On, every request that says nothing gets
no thinking too; a request that asks for thinking still gets it. It is the `api` object of `settings.json`
(`{"api": {"thinking_off_by_default": true}}`), it needs no gateway restart (a running gateway reads it on the next request),
and `plinth run`, `plinth serve` and `plinth gateway` read it from the same file. A **start** reads it too: with the switch on,
the Strata family's run config carries `reasoning_effort: "none"` (beside `thinking: "off"`, which older controls read) and
Basalt's model entry carries `reasoning-effort: "none"`; with it off neither key is written and the engine's own default
stands. So for Strata, PolyStrata and Basalt the switch also takes effect at the next **start**, and a level the person typed
in the extra arguments (`--reasoning-effort <level>`) is never overruled or duplicated: Plinth then writes no level of its own.

`plinth run MODEL --dry-run --json` prints the engine command line and the plan and starts nothing, and writes nothing: no build is imported, no engine program is run, no hardware probe is started (`nvidia-smi` is never started: the memory comes from the operating system and the graphics card from NVIDIA's driver library inside the same process), no model file is read to hash it, no digest is recorded and nothing is converted. It always carries `"dry_run": true`, `"writes_nothing": true`, `ready`, `steps`, `derived` (what would be converted: `state`, `needs_bytes`, `needs_exact`, `already_written_bytes`), `inputs` (`hashed`: whether the model files were read before), `estimate` (`bytes`, `exact`), `import` (the build a start would import, when the library has none) and `not_ready` (why there is no command). `hardware` says what the preview read without a program (`preview`, `started_a_program`, `gpu_read`, `gpus`, `ram_total_bytes`, `ram_free_bytes`), which library the card came from (`nvml_path`: the full path the driver's own NVML library was loaded from — `nvml.dll` on Windows, `libnvidia-ml.so` on Linux — `null` when none answered; it is never loaded by its bare name, so a file with that name next to the program or in the working directory is not used), which facts it left out (`unknown`, in words) and which probe a real start runs for them (`probed_by_a_real_start`); a fact that was not read is absent rather than guessed, so on a PC whose NVIDIA driver library does not answer the shown command line is the one for a start that finds no card, and the text says so on a `! not read here:` line. `command_line`, `bat` and `files` are filled only when `ready` is true, that is when the converted files are all there and the model files are known; otherwise they are `null` and the way to make them is `plinth engine prepare` (which asks for a write cap). `plinth serve --json`
starts the gateway with no model; a request that names a model with auto-load `allow` starts it, and a request that names another
such model while one runs switches to it (stop, load, answer) unless another request is in flight: then the answer is `409 switch_busy`
with `Retry-After`, and while the switch runs any request for a different model gets `409 another_model_loading`, also with
`Retry-After`. `plinth autoload set --switch-models false` (or `plinth serve --switch-models false`) keeps the running model instead.
`plinth serve --instances` serves the instance definitions under `<library>/instances` through the 0.1.9 registry instead of that
single-model flow (`docs/instances-v1.md` §2.3, §4.6, §6.3): `GET|POST /plinth/v1/instances`, `POST /plinth/v1/instances/<alias>/start|stop|restart`
and `GET /plinth/v1/instances/<alias>/logs?lines=N` drive the registry's own runner, a request is routed by instance (`model` names an
instance's alias or model alias), and every one of those routes is the management class — a state-changing one still needs the local
proof of this PC's management token. At the gateway's start it migrates the 0.1.x selection to `instances/default.json` once (a backup of
`settings.json`, `desktop-ui.json` and `autoload.json` first; nothing to migrate is a normal outcome, and `/v1` then answers `503
no_model_running` until an instance is created). **One gateway per library** (`docs/instances-v1.md` §8): the process that serves a
library takes `<library>/instances/.gateway.lock` for as long as it runs, so a second `serve --instances` over the same library —
even one told to listen on another port — exits with `gateway_locked` (1) and a sentence naming the gateway that already serves it.
Without the flag none of it exists and `serve` is the flow above.
`plinth quickstart REPO --json` does probe, download, run, one chat, stop in one go (`--dry-run` first).

`plinth run` starts the model on the engine Plinth recommends for it on this PC when `--engine` is not given. The order is the card's (on an RTX 50, an NVIDIA card reporting compute capability 12.x: PolyStrata, Strata, Basalt, then llama.cpp; on any other NVIDIA card PolyStrata, Strata, then llama.cpp; a card no specialist package was built for keeps llama.cpp first and the rest after it), and for a GGUF of a family no specialist that reads GGUF in place documents, llama.cpp leads because it reads the file without converting it — the specialists stay listed (`engine_choice_unlisted`). A native `.strata` pack is offered to Strata only, and a `.basalt` pack to Basalt only (on an RTX 50): `plinth run x.basalt` picks Basalt, and `--engine llama_cpp` on it is a usage error instead of a GGUF parse. `--engine` always wins over the order, including for a model the engine's own documentation does not list. The `starting` line carries `engine_order` (one entry per engine that can run this model here, best first: `engine`, `name`, `tier` `rtx_50`/`nvidia`/`fallback`, `reason` as a message code, `fallback`, `recommended`), `engine_explicit` and `engine_default`; `--dry-run` has the same three fields and prints the order in text too. A start that fails before the model is ready adds a `start_failed` line naming `next` (the following engine of the order) and a `plinth run … --engine <next>` hint on stderr: it never switches engine by itself, and the desktop's Studio shows the same offer as one button. `plinth models fit` answers for the engine a request would use.

In `engine list --json`, `active_build` identifies the installed build selected by the active pointer.
`install_candidate` describes what Plinth would install. `recommended_build` prefers the active build and falls back
to the installation candidate. An instance with its own pin uses that pin.

**Memory estimates.** Read `report.unconfirmed` and `report.estimated` before interpreting `fits`.
PolyStrata manages expert residency at runtime. Its estimate shows a reference with identified routed experts
mapped to RAM. Actual GPU usage can be higher. A missing reading or uncertain placement is no guarantee of success.
Use `models fit` for diagnostics. Do not chain it to launch with `&&` unless you want a negative result to stop your script.
Quickstart warns when the estimate is missing or high. The download budget, complete file checks and disk guards still apply.

**Several graphics cards: requested, supported, effective.** Three sets, and one source of truth. What was **requested** is
`--devices` (`auto` by default: every card that suits the engine; `0`, `0,1`: those cards by the number the plan and the hardware
list use; `cpu`: none, honoured by llama.cpp and reported as not applied by the Strata engines and Basalt, which cannot start on
the processor). What the build **supports** is read from its own `--help`/config: llama.cpp's `-dev, --device <dev1,dev2,..>`,
Strata GGUF's `--gpu LIST` ("comma-separated nvidia-smi/PCI indices"), the Go route's `--layer-split auto --split-device`, or one
card (the native `.strata` route's `--device`, Basalt's config `"gpu"`). A Strata GGUF build whose help names a card list and no
spread is asked the build itself (`--serve --layer-split bogus`, no model and no server): `0.1.77` answers with the flag's grammar
and therefore gets `--layer-split auto` beside its `--gpu`, bound with `CUDA_VISIBLE_DEVICES`, with `"gpu"` and `"layer_split"`
in the run config as the owner's own script has them; a build that answers `unknown argument: --layer-split`, or cannot be asked,
keeps the one-card launch and says so. What is **effective** is the cards that will really run,
and every video-memory figure, the context, the offload and the fit check come from that set and nothing else. So a route that
takes one card is sized from that one card (the best of your choice, not the first probed), and an engine that picks its own cards
(PolyStrata without its documented `--layer-split auto`, a llama.cpp build whose device list cannot be matched to the probe) leaves
the figure **unknown** and says so — never the requested cards' sum presented as if it were used. `plinth models fit --json` and
`plinth run --json` carry the three sets as `report.gpus` (`requested`, `supported`, `effective`, `effective_names`, `cards`,
`single`, `memory_known`, `total_mib`, `free_mib`, `unknown`) and every warning Plinth could not turn into a number as
`report.unconfirmed`. A start is refused only for a confirmed no (no card of the build's vendor, a real reading that is too low, a
model the engine cannot read); an unread reading or a device list that cannot be matched is a warning and the engine decides. Your
own extra arguments that name the cards win over the generated flags, and a conflict is flagged, not doubled.

**Strata, PolyStrata and Basalt take any model, with a warning.** No engine is hidden because of the model's family: a GGUF of a family an engine's own documentation does not list keeps its seat, and `run`, `run --json` and `engine prepare --plan-only --json` warn about the file set the engine was verified on — `run` prints it on stderr, `run --json` puts it in the `warnings` field of the `starting` line (and of `--dry-run`), `engine prepare --plan-only --json` puts it in `warnings`, and the engine decides at start. A file the engine cannot be given at all (a missing PLE table next to a `.strata` pack, missing tokenizer files, a
`.strata` pack or a `.basalt` pack passed to an engine that reads GGUF) is still refused, and the message names the file and the engine that reads it. The old
`--experimental` flag is accepted and does nothing; Basalt needs no switch.

**A GGUF on Basalt is a compatibility route, and the CLI says so every time.** Such a model is converted into a `.basalt` pack
first, and that pack can be much slower than a native Basalt pack (decode, and especially reading long prompts). `run`,
`run --dry-run` and `engine prepare` print it as a warning on stderr, and in `--json` the same two messages appear as
`notices`: an array of `{code, params}` with the codes `basalt_gguf_compat` and then either `basalt_native_pack_soon` (the
native pack is being prepared) or `basalt_native_pack_link` (`repo`, `file`, `size`, `sha256`) once it is published. The
notice is repeated when the converted pack already exists and is reused, and it never blocks the conversion or the start. A
native `.basalt` pack gets no such notice; a `.basalt` pack Plinth did not publish gets `basalt_pack_unverified` (`file`,
`size`, `sha256`) instead, and is run as it is: the download of a published pack is still checked against its published
SHA-256, and whether Basalt can load any other pack is Basalt's answer at start.

**Benchmark.** With the gateway running:

    plinth bench run --json                # about a minute; exit 0 when it completed, 1 when it did not
    plinth bench results --library D:\Plinth --json

**Metrics.**

    plinth metrics live --count 3 --json            # three samples, one JSON object per line
    plinth metrics history --library D:\Plinth --json --since 1h

**Status and stop.** Both talk to the management API of the gateway on this PC (default `http://127.0.0.1:17870`). `--url` takes
a clean origin only (see "Local only" below). `stop` proves that it knows the local management token by itself (the token is not sent).

    plinth status --json                   # exit 0 and running:true, or exit 3 and running:false
    plinth stop --json                     # asks the process to shut down, waits until the port is free; exit 0
    plinth stop --model-only --json        # unload the model, keep the gateway (`serve`) running

## Streaming commands

`run`, `serve`, `gateway`, `quickstart` and `metrics live` print one JSON object per line on stdout, each with
`schema` and `event`. Text mode is unchanged.

| Event | When | Fields |
|---|---|---|
| `starting` | `run`, before the engine starts | `model`, `engine`, `preset`, `ready_timeout_secs`, `url` |
| `ready` | the gateway answers on its port (a TCP connect succeeded) | `url`, `api_base`, `messages_url`, `management_url`, `model` (the name to put in requests; `null` for `serve`), `model_id` (library id or `null`), `model_path`, `engine`, `pid` (the plinth process), `engine_pid`, `port` (gateway), `engine_port`, `run_dir`, `native_messages`, `command`, `notes`, `ready_secs`, `remote` (`null`, or the access info when remote mode is on). `serve` adds `auto_load`, `auto_load_models` |
| `smoke_case`, `smoke_done` | `run --smoke` | one per chat check; `smoke_done` has `passed`, `cases`, `report` |
| `stopping` | Ctrl+C, `plinth stop`, or the end of a smoke run | `reason` (`signal` for Ctrl+C, `api` for `plinth stop`, `smoke` after `--smoke`) |
| `stopped` | the engine is down | `id`, `engine_pid`, `engine_port`, `seconds` |
| `stop_error` | the engine did not stop cleanly | `message` |
| `step`, `probe`, `downloaded`, `done` | `quickstart` | `step`/`of`/`message`; the probe result; the file, size, sha256, `verified`; `ok` and `exit_code` |
| `keys` | `run`/`serve` with `--show-key` | `access_key`, `management_key` |

`run --json` ends with exit 0 after `stopped`; `plinth stop` (or Ctrl+C) is the normal way to end it. Progress while
working (`progress`, `note`) goes to stderr as JSON lines.

## JSON shapes of the other commands

The fields below are the ones to rely on; more may be added, none will be renamed without a new `schema`.

- `hash`: `files[]` with `path`, `bytes`, `sha256`, `seconds`.
- `hw`: `os`, `cpu`, `memory`, `gpus[]`, `volumes[]`, `notes[]`, `summary`, `probe_ms`, `cuda_driver_version`.
- `net`: `addresses[]`, `urls[]`, `firewall`.
- `engine list`: `engines[]` (`id`, `installed[]`, `found[]`, `presets[]`, `derived`), `hardware`.
- `engine caps`: `builds[]`, one per installed build: `engine`, `version`, `backend`, `root`, `exe`, `exe_sha256`, `from_record` (read from `plinth-caps.json`), `recorded` (`true` when `plinth-caps.json` holds exactly this answer; this command never writes it), `facts` (by capability: `native_vision`, `gguf_vision_needs_family_name`, `bare_vision_last`, `vision_section_fatal` (the GGUF route's control), `native_vision_missing_file_degrades` (the native route; known only from the engine's start-up line `[vision] pictures are off: Failed to open ...`), `mtp`, `parallel`, `serve`; each `{label, state: yes|no|unknown, enabled, evidence{kind: engine_said|control_said|verified|none, ...}, sentence, at, declared[]}`; `enabled` is what Plinth does, which for `unknown` is the capability's own policy and never a refusal), `raw` (the `key=value` words the engine said), `models` (by content id, with `--model`: `file`, `asked`, `why`, `level`), `notes[]`. Precedence is what the engine said, then what the control's own code said, then Plinth's table of measured builds (keyed by the exe's SHA-256); a `BUILD.json` or `engine-component.json` line is shown under `declared` and never decides. A version string never decides anything. The exit code is 0 whatever the facts are.
- `engine install --dry-run`: `dry_run`, `engine`, `version`, `backend`, `assets[]` (`file`, `bytes`, `sha256`, `url`),
- `engine get-pack --dry-run`: `engine`, `dry_run`, `writes_nothing`, `ok`, `plan` (`route` `full` or `patch`, `repo`, `file`, `size_bytes`, `download_bytes`, `write_bytes`, `sha256`, `patch{file,bytes,sha256,chunks}`, `speed`, `requires`), `guards`.
  `download_bytes`, `would_write_bytes`, `guards`, `ok`.
- `download --dry-run`: `repo`, `revision`, `file`, `bytes`, `sha256`, `endpoint`, `source` (`huggingface`/`modelscope`: which registry answered), `already_in_store`,
  `would_write_bytes`, `guards`.
- `guards` (every dry run): `needed_bytes`, `reserve_bytes`, `disk{dir,free_bytes,needs_free_bytes,enough}`,
  `budget` (`null` when `PLINTH_MAX_NEW_BYTES` is not set, else `{env,limit_bytes,used_bytes,remaining_bytes,enough}`), `ok`.
- `models list`: `models[]` with `id`, `api_name`, `auto_load`, `vision`, `profiles`, ...
- `models fit`: `report` (what was checked), `profile`, `fits`, `engine` (the one the answer is for) and `engine_order` (the same order as `run`, each entry with `needs_preparation` when that engine would have to convert first).
  Without a saved profile the answer is for the engine a request would really start: the order's first entry that can start right now (a request never converts), so llama.cpp when the better ones would still have to make their files. The answer uses the same launch the start will make: `flash_attn` (`-fa`) and the micro-batch (`-ub`, from the preset and `--batch-size`) move the estimate; an estimate that settles on the processor is only run as a processor start for llama.cpp, and a `.basalt` pack is answered for Basalt, never read as a GGUF. `devices` in the launch's tuning (`auto`, `cpu`, or a list of card numbers) moves the estimate the same way it moves the command line: the figures are the total of the cards the launch may use.
- `models mtp-check`: `models[]` with `path`, `state`, `tier`, `candidate_tier`, `repo`, `file`, `digest`, `size_bytes`, `patch_bytes`, `patch_sha256`, `old_sha256`, `new_sha256`. `tier` (and everything the patch plan follows from) is set only when the file's SHA-256 is a pinned tier's old or new shard: a file with a tier's name and size and another content is `not_ours`, with `tier` null and `candidate_tier` naming the tier whose name and size it has.
- `models mtp-upgrade` (dry run): `dry_run`, `writes_nothing`, `plan{path,tier,repo,patch_path,patch_bytes,patch_sha256,shard_bytes,mode,free_bytes,needs_bytes,safe_needs_bytes,in_place_needs_bytes,safe_available,in_place_available,links,in_place_refused,safe_frees_nothing}`; with `--yes`: `ok`, `outcome{path,tier,mode,shard_bytes,patch_bytes,recovered,seconds}`. `in_place_refused` is why the in-place route cannot be used (a shared file, an unknown link count or no room); `safe_frees_nothing` is always true, because the safe route replaces this path's entry and keeps the old bytes until the other links are deleted.
- `stamp check`: `status` (`fresh`, `stale`, `missing`), `usable`, `fingerprint`, `changes[]`, `dir`.
- `status`: `running`, `url`, `pid`, `uptime_secs`, `listen`, `model{state,alias,engine,pid,requests_in_flight,requests_total,...}`, `remote{enabled}`.
- `stop`: `stopped`, `mode` (`shutdown` or `model_only`), `url`, `waited_ms`.
- Errors: `error{code,params,message}`. Codes you will meet: `model_not_found`, `blob_missing`, `corrupt_blob`,
  `no_build`, `already_running`, `step_cancelled`, `budget_exceeded`, `disk_full`, `all_endpoints_failed`, `io_error`,
  `invalid_request`. Their parameters are listed in `plinth-core`'s message catalog.

## Engine downloads, unpacked space and freed bytes / 引擎下载量、解压占用与已释放字节

For `engine install --dry-run` and `engine update --dry-run` only, the download figure is the sum of compressed package sizes to download and does not include the unpacked engine files. On `engine install --dry-run`, both `download_bytes` and `would_write_bytes` equal this figure, so the guards use that same value. On `engine update --dry-run`, `info.download_bytes` (when present) is this figure, but `would_write_bytes` is that figure only when `update_available` is true (0 if `info.download_bytes` is absent); when `update_available` is false, `would_write_bytes` is 0 even if `info.download_bytes` is non-zero. In both dry runs, `guards.needed_bytes` equals `would_write_bytes` and `guards.reserve_bytes` reports the reserve; `guards.disk.needs_free_bytes` equals `would_write_bytes` plus the reserve (and `guards.disk.enough` compares free space with that sum), while `guards.budget` compares `would_write_bytes` alone with what remains of `PLINTH_MAX_NEW_BYTES` and is `null` when the variable is unset; `guards.ok` combines the disk and budget checks. A real install or update also needs extra disk space for the unpacked engine files and can still refuse for space when it runs, so a dry-run `ok` is not proof that the unpacked engine will fit. On `engine update --dry-run`, `--to` is echoed in the JSON `to` field but does not change the check or estimate: `info` and `would_write_bytes` are still for the latest release, not the selected alternate build, and the text output states this when `--to` is given. This caveat does not apply to the other dry runs: `engine get-pack --dry-run` reports `plan.download_bytes` and `plan.write_bytes` and guards on `plan.peak_bytes`, and `download --dry-run` reports a model file's `bytes` (and `would_write_bytes` is 0 when the file is already in the store).

For freed bytes, `engine update` on llama.cpp reports `pruned[].bytes` and `reclaimed_bytes` for deleted downloaded build folders; `cache scan` reports `deletable_bytes`, `archives.bytes` and `runs.bytes`; and `cache clean` reports `deleted.archive_bytes`, `deleted.run_bytes` and `freed_bytes`. These figures count file lengths for the listed or removed names (`engine update` sums top-level regular files of the deleted build folder; `cache scan` and `cache clean` count archive file lengths and walk run folders recursively), not a measurement of physical disk space recovered: deleting one name of a hard-linked file frees no disk space until the last link is removed, and these counters make no link-count adjustment.

仅适用于 `engine install --dry-run` 与 `engine update --dry-run`：下载数字是待下载压缩包大小之和，不含解压后的引擎文件。`engine install --dry-run` 的 `download_bytes` 与 `would_write_bytes` 都等于该数字，guards 也使用同一个值。`engine update --dry-run` 的 `info.download_bytes`（存在时）是该数字，但 `would_write_bytes` 仅在 `update_available` 为真时才等于它（`info.download_bytes` 缺失时为 0）；`update_available` 为假时，即使 `info.download_bytes` 是非零数字，`would_write_bytes` 也为 0。在这两个 dry-run 中，`guards.needed_bytes` 等于 `would_write_bytes`，`guards.reserve_bytes` 报告保留空间；`guards.disk.needs_free_bytes` 等于 `would_write_bytes` 加保留空间（`guards.disk.enough` 用这个和比较可用空间），而 `guards.budget` 只把 `would_write_bytes` 与 `PLINTH_MAX_NEW_BYTES` 的剩余额度比较，未设置该变量时为 `null`；`guards.ok` 汇总磁盘与预算检查。真实安装或更新还需要额外磁盘空间存放解压后的引擎文件，运行过程中仍可能因空间不足而拒绝，因此 dry-run 的 `ok` 不能证明解压后的引擎一定放得下。`engine update --dry-run` 中 `--to` 只回显在 JSON 的 `to` 字段，不改变检查或估算：`info` 与 `would_write_bytes` 仍按最新发行版而非所选的其他构建计算（传 `--to` 时文本输出会说明尺寸是最新发行版的）。本说明不适用于其他 dry-run：`engine get-pack --dry-run` 分别报告 `plan.download_bytes` 与 `plan.write_bytes`，guards 按 `plan.peak_bytes` 检查；`download --dry-run` 的 `bytes` 是模型文件大小（文件已在存储中时 `would_write_bytes` 为 0）。

已释放字节方面：`engine update` 在 llama.cpp 上报告 `pruned[].bytes` 与 `reclaimed_bytes`，对应被删掉的已下载构建目录；`cache scan` 报告 `deletable_bytes`、`archives.bytes` 与 `runs.bytes`；`cache clean` 报告 `deleted.archive_bytes`、`deleted.run_bytes` 与 `freed_bytes`。这些数字按所列或所删名字的文件长度累计（`engine update` 只累计被删构建目录顶层的普通文件；`cache scan` 与 `cache clean` 的归档按文件长度计，run 目录递归遍历），不是实际回收物理空间的测量：文件存在硬链接时，删除其中一个名字不会释放磁盘空间，直到最后一个链接也被删除；这些计数没有按硬链接数校正。

## Safety guards

These hold for every command and cannot be switched off from the command line.

- **`PLINTH_MAX_NEW_BYTES`** is a hard cap on new bytes one library may add, counted over all its runs (a plain number of bytes such as `5000000000`; `5GB` is rejected, never read as "no limit"). A download,
  an engine install or update, or a conversion that would pass it is refused before it starts (exit 2, `budget_exceeded`).
  The desktop app reads the same number with the same meaning, from `<library>/.budget.json`, which also records the paths
  Plinth charged (the partial file of a download and, once it lands, the store blob it became; the folder of a conversion; the
  native Basalt pack and the patch it was built from). The record of a file holds exactly the bytes the ledger charged for it,
  so a resumed download records (and later gives back) only the bytes it wrote. Bytes are given back only for a charged path that
  Plinth itself deletes and that really leaves the disk (the cache page's cleanup, or a failed step that deletes its output); a
  file that was in the library before the ledger existed, an untracked store temp file, or anything else this ledger never
  charged frees space but gives no room back. Bytes deleted in Explorer are not noticed, so a refusal says to delete that ledger
  file to start a new budget. `--dry-run` shows `guards.budget` with what is left.
- **Free space.** A write needs its size plus a reserve (512 MiB) free on the drive. `--dry-run` reports it
  as `guards.disk`.
- **Never converts by itself.** Only `engine prepare` converts, and only when you run it. `run`, `serve` and
  `quickstart` never start a conversion. The one exception is PolyStrata's tokenizer (about 14 MB, a few seconds), which that engine makes again at its first start after an update. A restart after an engine update starts no other conversion. Every conversion runs under the memory limits in [conversion-memory.md](conversion-memory.md).
- **Downloads are verified** by SHA-256 and resumable; a bad file is quarantined, not used.
- **Local only.** `status`, `stop` and `bench run` accept only a clean address of this PC: `http://` and `127.0.0.1`, `::1` or
  `localhost`, a port, nothing else. A user name or password, a path other than `/`, a query or a fragment is refused with a
  message that names the wrong part and does not repeat what you typed (it may hold a secret). `--key` and
   `PLINTH_MANAGEMENT_KEY` are accepted by `status`, `stop` and `bench run` and **ignored**: these commands only talk to this PC, where they prove themselves with the local management token and send no key (a relay in the middle would read it). The keys are for other devices. The local management token is not sent either. No redirect is followed and no proxy is used: a gateway does not redirect, so a redirect is treated as "not Plinth". A device on the network
  cannot call `POST /plinth/v1/shutdown`: management routes answer 403 to non-loopback peers, and the shutdown route refuses
  remote entries on its own.
- **Changing anything through the management API needs a proof of the local management token.** Every management request that
  is not a plain read (`stop`, `shutdown`, load, unload, settings, profiles, auto-load, speed test) must carry one, also from this
  PC. See "The local management token" below. Reading `status` needs none.
- **No hidden writes.** `--dry-run` creates nothing, not even the library folder.
- **Keys are secrets.** They are never printed, except by `--show-key` (`run`, `serve`, `gateway`), which prints the access key
  and the management key in clear text (a `keys` event under `--json`). Treat that output as a secret: do not paste it into a
  chat, an issue, a log or a pipeline that stores output. The local management token is never printed at all, not even by
  `--show-key` and not in `--json`.
- **`hub probe` is the one schema 2.** Every other `--json` object says `"schema": 1`; the probe report is a versioned file
  format that other tools read, so it keeps `"schema": 2` (see the table above).

## The local management token

Any program on this PC can open `127.0.0.1:17870`, so "the request came from loopback" does not show that the user who
runs Plinth sent it. The management API (`/plinth/v1/...`) therefore wants a secret that only this user can read for
every request that changes something.

- **What it is.** 32 random bytes (base64url, 43 characters), created the first time the app, `plinth run`, `serve` or
  `gateway` starts, and kept in the platform's secret store: the **Windows Credential Manager** on Windows, the user-only
  secret files in the Plinth data folder on Linux. The target is `Plinth/secret/local_management_token`, or the prefix in
  `PLINTH_CRED_TARGET`, and only the signed-in user can read it. It is not in `settings.json`; on Windows no file holds it.
- **Who proves it.** The desktop app and every CLI command that calls management (`stop`, `bench run`) read the token themselves
  and prove they know it. You do not pass it. The token never goes over the wire (see "How the proof works" below).
- **What happens without a proof.** `401` with `error.code` `local_token_required` on every state-changing management route
  (`POST`, `PUT`, `PATCH`, `DELETE`), including `shutdown` and `stop`. A gateway that has no token (the secret store could
  not give one) answers `503` there and still serves models and reads. Reads (`GET /plinth/v1/status`, `/models`, `/metrics`
  ...) stay open on loopback and do not show the token, a key or a path beyond what they showed before.
- **Remote mode keeps its own rules for other devices.** The access key and the management key work as before for other devices
  (and for a script on this PC that sends one). From this PC a request with a valid proof needs no key, also with remote access,
  remote management and no loopback exemption: `status`, `stop`, `bench run` and the app send the proof and no key. A
  state-changing call from this PC still needs the proof, a key does not replace it (the loopback exemption below is the one
  exception). Other devices never need or can use the proof.
- **The loopback exemption is an explicit exception.** `--loopback-exempt` on `run`, `serve` and `gateway` (and a
  `remote.loopback_exempt` already in the settings file, which the desktop app has no switch for) is read only when remote
  mode is on and keys are required; with remote mode off, or in the no-key LAN mode, it changes nothing. In key mode it lets
  this PC skip the access key, and the gateway's local-proof gate admits a same-origin management request from this PC as the
  `/admin` page's own request (`Auth::Exempt`) without the local management token. A program on this PC that can send what the
  local admin page can send may therefore start, switch or stop the running model, or change settings, with no key and no `/admin`
  sign-in; the exemption does not add a way to edit model files. This is the switch's pre-existing behaviour, kept deliberately. It is not the no-key LAN mode (private LAN clients
  admitted without a key are a different switch), no other device gets it, and the unsigned admin page still disables every
  write control. Keep it on only when you trust every other user and program on this PC. Default: off, and the flag applies to
  that run only. `GET /plinth/v1/status` reports it in `remote.loopback_exempt`, and `plinth status` prints a warning when it
  is in effect.
- **Browsers.** A web page may call the management API only when its origin is the app's own (`http://tauri.localhost`,
  `https://tauri.localhost`, `tauri://localhost`). A page on another localhost port (`http://localhost:5173`, a dev server, a
  chat web UI) gets `403 origin_not_allowed` on every management route, token or not. The inference routes (`/v1/...`) keep
  accepting local pages as before.
- **When something else listens on the port.** If the program that answers cannot prove that it knows the token (another
  user took the port while Plinth was not running, or any other server), `stop` and `bench run` stop after the
  challenge, send it nothing else (no key, no body), and fail with `error.code` `local_peer_unverified`: "Something else is
  listening on that port". Close that program or use the gateway port Plinth uses. A reply that is a redirect is treated the same
  way and is not followed.
- **How the proof works.** (1) The client sends `GET /plinth/v1/auth/challenge?c=<32 random bytes, base64url>` with no credential.
  The gateway answers a single-use `server_nonce` (32 bytes, valid 30 s, at most 256 open) and
  `server_proof = HMAC-SHA256(token, "plinth-server-v1" | client_nonce | server_nonce)`. (2) The client checks `server_proof` in
  constant time; if it is wrong, nothing else is sent. (3) The client sends the request with the header
  `x-plinth-local-proof: <server_nonce>.<client_proof>`, where
  `client_proof = HMAC-SHA256(token, "plinth-client-v1" | server_nonce | client_nonce | METHOD | path?query | SHA-256(body))`.
  The path and query that are signed are the ones the HTTP client puts on the wire (a space or a non-ASCII character in the query
  is percent-encoded first). Reads carry a proof as well (an empty body); `status` without a token on this PC (the app never ran as you) is a plain request,
  which a gateway that is not in remote mode answers as well. The gateway admits a request from this PC with a valid proof
  **before** it looks for a key.
  (4) The gateway recomputes it, compares in constant time and uses the nonce up (also when the proof is wrong), so a replay, an
  expired nonce, or a proof reused for another method, path, query or body gets `401`. All values are base64url without padding.
- **Never printed.** Not by the CLI (not with `--json`, not in errors), not in the access log, not in diagnostics bundles (the
  value is on the redaction list, and a `token: ...` line is blanked too). It is never sent either.
- **If you script against the API yourself** (not through `plinth`), read the token as the same user, for example
  with the Win32 `CredRead` call for the target above (or the secret file on Linux), and do the exchange above. Verify `server_proof` before you send
  anything else, and do not follow redirects. Another user, a service under another account or a sandbox without
  access to your secret store cannot, which is the point.

## Using the doc in tests

`crates/plinth-cli/tests/agent_cli.rs` checks the shapes and exit codes above on every run, including closed stdin and
the command tree (`every_command_takes_json`). `crates/plinth-cli/tests/run_json.rs` starts `run --json` and `serve --json`
on a fake engine, reads the `ready` line, calls `status` and `stop`, and checks the ports are free again.

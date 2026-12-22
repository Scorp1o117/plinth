# Author an engine package offline

Run `python3 -I -B tools/engine-package/author.py ACTION` from the repository
root with Python 3.9 or newer. Pi can use the same fixed actions with a JSON
stdin stream. Each returns one UTF-8 JSON value. Invalid input exits 2 with an
error on stderr. Limit each request to 16 KiB. The tool reads no installed
configuration and never opens a path supplied in JSON.

1. Run `template` without input to get the fictional Firefly example. Edit its
   public fields. Keep the executable relative to a separately chosen build.
2. Feed the package to `check`. A valid result describes structure only.
3. Feed `export` an object containing `package` and a separate `local` object.
   Only the validated package is serialized. Use an empty local object if no
   local settings are needed. Never send secrets to Pi. Review all public text
   including names and relative filenames before sharing. The tool cannot
   recognize a secret deliberately placed in a public label.
4. On another machine feed `preview` an object containing the exported
   `package` and a fresh `profile`. Keep this output private since it shows
   local paths. No install, probe, execution, signing or upload is available.
   Any future launch or submission requires separate explicit user confirmation.

For example, with the working directory set to this folder, the following
Python snippet transfers the JSON in memory between two profiles.

```python
import json, subprocess, sys

def author(action, value=None):
    data = b"" if value is None else json.dumps(value).encode()
    result = subprocess.check_output([sys.executable, "-I", "-B", "author.py", action],
                                     input=data)
    return json.loads(result)

draft = author("template")
author("check", draft)
package = author("export", {"package": draft, "local": {"build": "D:/demo"}})
profile = {"build": "/opt/demo", "model": "/data/model.gguf", "port": 9300,
           "format": "gguf", "context": 2048, "gpu_layers": 0}
print(author("preview", {"package": package, "profile": profile}))
```

## Local Pi entry: discover templates, summarize changes, adapt, preview, export, verify or cancel

`pi_author.py` is the local JSON entry for a caller such as Pi. It starts from
the fixed Firefly template, applies only public overrides (`id`, `version`,
`name`, `executable`, `args`, `formats`), and reuses the existing author and
binding preview functions. It never imports, binds, launches, uploads or
persists an authorization. Every success response carries
`"writes_nothing":true`, `"authorized":false` and `"executed":false`.

Run `python3 -IBS tools/engine-package/pi_author.py ACTION` from the repository
root with Python 3.9 or newer; stdout is one JSON object and invalid input
exits 2 on stderr. For a first look at what is available, `templates` reads
only the bundled template source and takes an empty request object. It returns
the template's `id`, `version`, `name`, ready-to-use `overrides`, its own
declared formats, the formats accepted by `preview`, and the required profile
fields. Currently only the fixed Firefly template (`firefly-demo`) is listed:
its `declared_formats` are `gguf` and `strata_pack`, while `formats` are the
four formats accepted by preview validation (`gguf`, `strata_pack`,
`basalt_pack`, `sherpa_onnx`). An undeclared format can still be previewed with
`declared:false`; that is a description check, not an engine test. Future
template additions with different required fields must update the extension's
closed `profile` schema in sync (currently only `build`, `format`, `model`,
`port`, `context`, `gpu_layers` are accepted); `templates` does not widen that
schema.

```sh
printf '{}' | python3 -IBS tools/engine-package/pi_author.py templates
```

A minimal replayable preview of the unchanged Firefly template uses only
display labels and does not open `build` or `model` or execute anything (the
paths below are synthetic labels, not files to create):

```sh
printf '%s' '{"profile":{"build":"/synthetic/build","model":"/synthetic/model.gguf","port":9300,"context":2048,"gpu_layers":0,"format":"gguf"}}' |
python3 -IBS tools/engine-package/pi_author.py preview
```

The result is a read-only mapping with `trust:"external"`,
`support:"unknown"` and `declared:true`. Replacing `format` with
`basalt_pack` previews the same template with `declared:false`, showing the
difference between declared and previewable formats without running an engine
or adding a binding; keep preview output private.

`describe` takes an optional `overrides` object (empty input describes the
unchanged template) and returns the validated `package` and its PEC
`description`. That description is the same value printed by `author.py pec`
and the form accepted by `plinth engine preview --stdin FORMAT --json`. The
tool never opens any build, model or executable path while describing.

```sh
printf '%s' '{"overrides":{"id":"demo-engine","version":"1.0.0","name":"Demo Engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}' |
python3 -IBS tools/engine-package/pi_author.py describe
```

`changes` takes the same optional `overrides` and returns a compact read-only
summary of the adapted public package against the template. `changed_fields`
contains only allowed public field names (`id`, `version`, `name`, `executable`,
`args`, `formats`); `format_additions` and `format_removals` list declared format
deltas. It never returns field values, local/private settings, paths or
commands, writes nothing, and does not alter `describe` or `export` output. Use
it before export to confirm what changed.

```sh
printf '%s' '{"overrides":{"name":"Demo Engine","formats":["gguf","sherpa_onnx"]}}' |
python3 -IBS tools/engine-package/pi_author.py changes
```

`pec` takes the same optional `overrides` and returns the copyable public PEC
description text in `text`: the exact bytes printed by `author.py pec`, at most
16 KiB UTF-8, with only the six public PEC fields (`schema`, `contract`,
`engine_id`, `executable`, `args`, `formats`) and no package wrapper, hashes or
local/private paths. Paste that text unchanged into the Engines page custom
engine preview (choosing a format there) or pipe it to `plinth engine preview
--stdin FORMAT --json`; it reads no build, model or executable path.

```sh
printf '%s' '{"overrides":{"id":"demo-engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}' |
python3 -IBS tools/engine-package/pi_author.py pec
```

`export` takes the same optional `overrides` and returns the copyable public
package text in `text`: byte-identical to `author.py export` with an empty
`local` object, at most 16 KiB UTF-8, with only the six package envelope fields
(`id`, `version`, `name`, `kind`, `schemaVersion`, `engine`) and no local
settings, private paths, hashes or wrapper. It is intentionally separate from
`pec`: `pec` is the engine description for the desktop preview, while `export`
is the full public package for a catalog submission. It accepts no local or
path input, writes no file, and never submits, uploads, binds or authorizes.

```sh
printf '%s' '{"overrides":{"id":"demo-engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}' |
python3 -IBS tools/engine-package/pi_author.py export
```

`export-preview` takes the same optional `overrides` as `export` and returns
read-only metadata for the exact public package bytes `export` would emit,
without writing, uploading, signing or authorizing anything: `filename` (the
suggested basename `<id>-<version>.json`; if its first dot-separated component
is a Windows reserved device name — `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`
or `LPT1`–`LPT9`, matched case-insensitively — the basename is prefixed with
`engine-`, so `con.demo` becomes `engine-con.demo-1.0.0.json`; other names are
unchanged and package validation/bytes are untouched), `bytes` (UTF-8 byte
count), `sha256` (the SHA-256 of exactly those bytes) and the validated public
`package`. Use it
before export to see the filename, size and digest to share and compare
`sha256` with `describe.package_sha256`; after export, compare `bytes` and
`sha256` with the saved package. Existing `describe`, `preview`, `pec` and
`export` output contracts are unchanged. The offline `author.py
export-preview` action accepts the same `{"package":..., "local":...}` input as
`author.py export` and returns the same metadata object.

```sh
printf '%s' '{"overrides":{"version":"2.0.0","formats":["gguf"]}}' |
python3 -IBS tools/engine-package/pi_author.py export-preview
```

**Save reviewed export bytes on Windows / 在 Windows 保存已核对的导出**

For a Windows user path without encoding-changing text redirection, save the
Python 3 standard-library helper below as `save_reviewed_export.py` in the
repository root and run it from that root (use `python` or `py -3` on Windows).
First obtain and review `export-preview.sha256` from the existing
`export-preview` action above; pass that reviewed value as `EXPECTED_SHA256`.
Keep the request JSON (`{"package":..., "local":...}`) in `REQUEST.json`; do
not embed raw package/private fields in a shell command or interpolate them
through the shell. The helper reads the file as bytes, passes those bytes on
stdin to the existing `author.py export`, compares the captured public bytes
strictly with `EXPECTED_SHA256`, then creates a new output exclusively from
those exact bytes (`O_CREAT|O_EXCL|O_BINARY`) and refuses to overwrite an
existing file. It prints no request/private fields and never submits, imports,
uploads or authorizes anything; continue with the separate submission
preview/confirmation flow after saving.

```sh
python save_reviewed_export.py EXPECTED_SHA256 REQUEST.json NEW_OUTPUT.json
```

在 Windows 保存导出字节时不要使用会改变编码的文本重定向；将下面的 Python 3 标准库示例
保存为仓库根目录下的 `save_reviewed_export.py`，并从仓库根目录运行（Windows 用
`python` 或 `py -3`）。先通过上面的 `export-preview` 核对公开字段，并将其
`sha256` 作为 `EXPECTED_SHA256`。把请求 JSON（`{"package":..., "local":...}`）
保存在 `REQUEST.json` 中，不要把原始包/私有字段拼进命令行或交给 shell 插值。示例按
字节读取文件并通过 stdin 交给现有 `author.py export`，将捕获的公开字节摘要与
`EXPECTED_SHA256` 严格比较后，才以 `O_CREAT|O_EXCL|O_BINARY` 新建并写入该字节，
拒绝覆盖已有文件；不打印请求/私有字段，也不自动投稿、导入、上传或授权；保存后继续
使用独立的投稿预览/确认流程。

```python
"""Save one reviewed public package export exclusively (Python 3 stdlib).

Cross-platform example for Windows/macOS/Linux; run from the repository root:
    python save_reviewed_export.py EXPECTED_SHA256 REQUEST.json NEW_OUTPUT.json

EXPECTED_SHA256 must be the export-preview.sha256 you already reviewed.
Reads REQUEST.json as bytes, runs the existing author.py export command with
those bytes on stdin, checks the captured public bytes against EXPECTED_SHA256,
and only then creates NEW_OUTPUT.json exclusively. It never overwrites a file,
prints private fields, touches a catalog, or submits anything.
"""

from hashlib import sha256
import os
from pathlib import Path
import subprocess
import sys

AUTHOR = Path("tools/engine-package/author.py")


def main(argv):
    if len(argv) != 4:
        return "usage: save_reviewed_export.py EXPECTED_SHA256 REQUEST.json NEW_OUTPUT.json"
    expected, request_path, output_path = argv[1:]
    if not expected:
        return "provide the reviewed export-preview.sha256; nothing saved"
    try:
        request = Path(request_path).read_bytes()
    except OSError:
        return "could not read export request bytes; nothing saved"
    proc = subprocess.run(
        [sys.executable, "-IBS", str(AUTHOR), "export"],
        input=request, capture_output=True, check=False)
    if proc.returncode != 0:
        return "author export failed; nothing saved"
    raw = proc.stdout
    if sha256(raw).hexdigest() != expected:
        return "export digest does not match reviewed export-preview.sha256; nothing saved"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_BINARY", 0)
    try:
        fd = os.open(output_path, flags, 0o600)
    except FileExistsError:
        return "output already exists; refusing to overwrite; nothing saved"
    except OSError:
        return "could not create output exclusively; nothing saved"
    with os.fdopen(fd, "wb") as stream:
        stream.write(raw)
    return None


if __name__ == "__main__":
    problem = main(sys.argv)
    if problem:
        print(problem, file=sys.stderr)
        sys.exit(1)
```

`verify` reads one JSON request object `{"package_text":"<received public
package JSON text>"}` on stdin; the **entire UTF-8 request including the JSON
envelope and all JSON escaping** must be at most 16 KiB. `package_text` must be
the full six-envelope-field public package text (not a PEC description, file
path, command or private field). It reuses the strict `author.py` package
validation and returns the validated six-field PEC description text in `text`
(byte-identical to `author.py pec` for that package), with fixed no-echo
errors on invalid, PEC-only, private-field or oversized input. It reads no file
or path, writes no file, and never installs, submits, binds, authorizes or
executes.

```sh
python3 -IBS -c 'import json,sys; print(json.dumps({"package_text": sys.stdin.read()}))' \
  < received-package.json |
  python3 -IBS tools/engine-package/pi_author.py verify
```

To produce a minimal replayable `received-package.json` from the export step
above (the file holds only the public package text, unchanged):

```sh
printf '%s' '{"overrides":{"id":"demo-engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}' |
python3 -IBS tools/engine-package/pi_author.py export |
python3 -IBS -c 'import json,sys; sys.stdout.write(json.load(sys.stdin)["text"])' > received-package.json
```

Then the wrap/verify command above returns the same six-field PEC as
`author.py pec < received-package.json`; it only checks, never executes,
installs, submits or binds.

Because JSON escaping and the envelope count against the 16 KiB **entire
request** limit, some valid public packages whose text is close to 16 KiB may
not fit in this Pi request. Do not raise the limit; for such a package use the
existing offline
`python3 -IBS tools/engine-package/author.py pec < received-public-package.json`
entry to validate the package text and print the same PEC description.

`preview` takes the same optional `overrides`, a local author `profile` (the
same fields as `author.py preview`), and optionally both `private_profile` and
`selected_file` for the existing local binding preview. It returns the private
local preview and, when both paths are supplied, the exact plan from
`binding.py preview`, without writing a profile or binding and without
creating a store. Keep `describe` output public and keep `preview` output and
local paths private.

When both paths are supplied, the existing `binding.plan` read boundary is:
`private_profile` is resolved strictly as an existing directory (it is not
created or opened as a database), and `selected_file` must be an absolute
regular file outside the `.plinth-engine-bindings-v1` store, without a
symbolic link or reparse point. `binding.plan` opens only that selected file
read-only, checks its identity before and after hashing the whole file, and
returns the local path and digest in the private plan. It never follows paths
from the package, opens SQLite, or writes a store, journal, binding or
consent. `describe` never opens or executes any path from JSON.

```sh
printf '%s' '{"overrides":{"id":"demo-engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]},"profile":{"build":"/opt/demo","model":"/data/model.gguf","port":9300,"format":"gguf"},"private_profile":"/tmp/private profile","selected_file":"/data/selected-build"}' |
python3 -IBS tools/engine-package/pi_author.py preview
```

`cancel` takes no input, does not read standard input, and is the explicit
cancel path: `python3 -IBS tools/engine-package/pi_author.py cancel` returns
`{"action":"cancel","cancelled":true,"writes_nothing":true,"authorized":false,"executed":false}`
and touches nothing. Starting an import or launch remains a separate explicit
user decision outside this entry. Run `python3 -IBS test_pi_author.py -v` for
the isolated fixture tests.

## Optional explicitly loaded Pi author extension

`tools/engine-package/pi/plinth-author-extension.js` is an optional minimal Pi
extension for the local author flow. It is deliberately not placed in
`.pi/extensions` or `~/.pi/agent/extensions`, so it is never auto-discovered;
do not install it globally or change Pi settings for it. Load it explicitly
for one session with:

```sh
pi -e ./tools/engine-package/pi/plinth-author-extension.js
```

It registers one `plinth_author` tool with the `describe`, `templates`,
`changes`, `preview`, `pec`, `export`, `export-preview`, `verify` and `cancel`
actions, mapping them to the existing `pi_author.py` entry. `templates` accepts only
`action:"templates"` and returns each listed template's ready-to-use
`overrides`, declared and previewable formats and required `profile_fields`;
it reads only the bundled template source, writes nothing and never executes an
engine. `changes` accepts only `action` plus optional `overrides` and returns
only `changed_fields`, `format_additions` and `format_removals`, never values,
paths, commands or private settings. It uses
Node `child_process.spawn` with `shell: false`, fixed `-IBS` Python flags, a
fixed platform interpreter (`python` on Windows, `python3` elsewhere), the
fixed `../pi_author.py` script path resolved from the extension module itself,
and fixed working directory; model input cannot name the command, script, cwd,
or any local file. The child gets only a minimal environment allowlist (PATH
and platform runtime/locale variables, never host tokens or the full
environment), the bounded JSON request goes only on stdin (16 KiB request cap),
combined stdout+stderr is capped at 64 KiB, timeout is 15 s, and `cancel` opens
no stdin pipe. Abort before spawn never starts a process; abort/timeout/output
overflow kills the child, destroys its pipes, removes listeners and clears its
timer. Nonzero child exits and malformed outputs produce fixed sanitized
errors without child stderr, model values, paths or tracebacks. A refused
author edit keeps the fixed `details.error:"local author tool refused the
request"` code and adds only fixed recovery guidance in the error content and
`details.recovery` (keep the draft unchanged, correct public fields/formats
using `templates`/`describe`, then retry preview or export); `verify` refusals
give retry guidance for the full public package text and the offline
`author.py pec` fallback for over-limit saved text, still without echoing input.
Model
`profile.build`/`profile.model` are display labels only and are never opened;
`private_profile` and `selected_file` are neither in the schema nor accepted,
so model input cannot select a local read path. It has no import, bind, launch,
install, upload or authorization action.

### Share an adapted engine to the desktop preview

Call `plinth_author` with `action:"pec"` and optional public `overrides`; the
tool's text content is the copyable public PEC description, not a JSON wrapper:

```json
{"action":"pec","overrides":{"id":"demo-engine","version":"1.0.0","name":"Demo Engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}
```

The returned text is byte-identical to `author.py pec` for the same package and
contains only the six PEC fields. It is at most 16 KiB UTF-8 and uses the same
text input contract as the Engines page custom engine preview (#491): paste it
unchanged into that dialog, choose the model format, and preview locally there.
It never includes private local profile values, paths, hashes or wrapper keys,
never reads model-selected paths, writes no file, and creates no binding,
authorization or execution. `describe` remains available for structured
inspection (`package`, `description`, digests and boundary flags); use `pec` for
the directly copyable text.

### Share a public package for a catalog submission

Call `plinth_author` with `action:"export"` and optional public `overrides`;
the returned content text is the exact public package bytes (identical to
`author.py export` with `local:{}`), not the engine description and not a JSON
wrapper. It contains exactly the six closed package envelope fields `id`,
`version`, `name`, `kind`, `schemaVersion` and `engine`, is at most 16 KiB
UTF-8 and has no trailing newline, local settings, private path, digest or log
line:

```json
{"action":"export","overrides":{"id":"demo-engine","version":"1.0.0","name":"Demo Engine","executable":"bin/demo","args":["-m","{model}","--port","{port}"],"formats":["gguf"]}}
```

This is deliberately separate from `pec` (the six-field PEC description for
the Engines desktop preview). To share the package, the user must explicitly
review the public fields, manually save the returned text unchanged to a file,
derive its SHA-256 independently (including exact bytes/whitespace), and pass
it to a chosen catalog submission workflow only if they decide to; for example
`scripts/plugin_market/private_catalog.py DIR submit AUTHOR SHA256` reads raw
package bytes from stdin. The tool never writes that file, hashes it, uploads,
submits, binds, authorizes or executes anything, accepts no file/path/local
input, and keeps `cancel` as a separate no-side-effect action.

### Verify a received public package and get desktop PEC text

Call `plinth_author` with `action:"verify"` and `package_text`: the exact
public package JSON text received from another person. Only `action` and
`package_text` are accepted; the text must be a full six-envelope-field
package (not a PEC description, not a file path, command or private field).
The tool checks the **entire UTF-8 request** `{"action":"verify",
"package_text":"..."}` including JSON escaping and envelope against the
existing 16 KiB limit before spawning; `pi_author.py` enforces the same limit
on its request stdin. The tool reuses the same strict `author.py` validation
and returns the validated six-field PEC description text as copyable content
(byte-identical to `author.py pec` for that package), ready to paste into the
Engines page custom engine preview for a read-only local check. Rejected or
oversized input returns a fixed sanitized error with no echo of the received
text; the output never mixes received untrusted names or instructions into the
validated PEC fields. It reads no local file or path, writes nothing and never
installs, submits, uploads, binds, authorizes or executes.

If escaping and envelope make a valid package's verify request exceed 16 KiB,
do not raise the limit: use the existing offline `python3 -IBS
tools/engine-package/author.py pec < received-public-package.json` entry for
that saved public package (it reads the package from stdin and prints the same
PEC text without the Pi tool reading a path). Keep `verify` (received full
package -> desktop PEC), `export` (template/overrides -> public package), and
`pec` (template/overrides -> PEC) distinct.

The extension is offline-simulated with the recorded tool interface and the
real `pi_author.py` CLI, without loading Pi or touching the Orca runtime:

```sh
node tools/engine-package/pi/offline_simulation.mjs
```

This simulation is not a Pi runtime or extension load test; the actual explicit
`pi -e` load remains an unverified host boundary. The unittest wrapper
`test_pi_extension.py` runs the same offline simulation during normal test
discovery when Node is available (and skips when it is absent).

## Wire format and PEC

`firefly.json` is a complete v1 package. Its six fields are required.
`id` matches the PEC engine key, `version` is the package's numeric
major.minor.patch, `name` is public, `kind` is `engine`, `schemaVersion` is 1
and `engine` is a PEC v1 description. A catalog records source, author and
SHA-256 of the exact exported bytes separately. These convey no execution trust.

Use each flag with the corresponding placeholder from `FLAGS` in author.py.
Model and port are required. Only include context and GPU layers in the local
profile when mapped. The tool supplies loopback. Formats are declarations
(`gguf`, `strata_pack`, `basalt_pack`, `sherpa_onnx` or an empty list).
An unlisted format remains previewable. The portable checker covers a strict
subset of PEC and has no evidence about an actual build.

The native desktop tray-menu "Check local custom engine" entry added in #504
offers the same four format choices, including `gguf`, and performs a separate
read-only check of a user-selected PEC and executable with the 16 KiB PEC
bound, a redacted summary and an explicit recheck/confirm step. It never saves
a binding, registers, authorizes, starts or executes an engine; a previewable
or declared format is only a validation result, not runtime evidence.

For the Rust contract check, pipe the output of `pec` to the trusted
`preview_pec` example with a format argument. It calls
`Description::import` and `Description::preview(format, None)` from #408.
From the repository root in a POSIX shell with offline dependencies available,

```sh
python3 -I -B tools/engine-package/test_author.py -v
cargo test --locked --offline -p plinth-engines --example preview_pec
python3 -I -B tools/engine-package/author.py pec < tools/engine-package/firefly.json |
  cargo run --quiet --locked --offline -p plinth-engines --example preview_pec -- gguf
```

## Bind a local reference after review

Use Python with SQLite support from this folder. Choose an existing private
profile directory and the absolute path of a local regular file. Obtain the
expected lowercase SHA-256 independently. A catalog caller can pass the exact
bytes from `entry, raw = catalog.fetch(share)` and `entry.sha256`. For the
offline route use the same original bytes and expected digest as the catalog
preview. Re-encoding a preview or JSON document changes its byte identity.

```sh
python3 -IBS binding.py preview "$PROFILE" "$SHA256" "$FILE" < firefly.json
```

Review the profile, package ID, version, declared arguments, chosen path and
file digest. Preview hashes the whole file without executing it or writing
a profile. Cancel by stopping here. Only after the user agrees, copy the
`confirmation` value into `TOKEN` and run the import with the same inputs.

```sh
python3 -IBS binding.py import "$PROFILE" "$SHA256" "$FILE" --confirm "$TOKEN" < firefly.json
python3 -IBS binding.py check "$PROFILE" "$SHA256" "$FILE"
```

Before removing a reference, the optional read-only `revoke-preview` action
reports whether that package has an active binding in this profile without
reading the selected file, creating a missing store, issuing a confirmation
token, or changing any file:

```sh
python3 -IBS binding.py revoke-preview "$PROFILE" "$SHA256"
```

It returns `bound` (`true` when an active reference exists for this profile
and package, otherwise `false`), `sha256`, `writes_nothing: true`, and a fixed
`impact` explanation: revoking clears only the active local reference for this
package in this profile, keeps the stored public package bytes, other bindings
and other profiles, and the selected file, and is not start authorization or
an uninstall. The output contains no path, private field, other-profile
identity, source or start capability; a missing store reports `false` and is
not created.

To remove only this reference while keeping the original package, run

```sh
python3 -IBS binding.py revoke "$PROFILE" "$SHA256" --confirm
```

Use a local profile directory controlled by the current user. On first
confirmed import the tool creates a private `.plinth-engine-bindings-v1`
subdirectory for the database and its SQLite journals. Keep all user files
outside that subdirectory. Its ownership record binds the directory and
database file identities to this profile. The database stores the validated
bytes and local reference separately. Never share the store, preview output
or shell history. Share only the public package from `author.py export`.

A different version or digest needs its own confirmation. Revoke before
replacing an existing reference. Check reads only an engine file explicitly
selected by the caller and fails on a stale reference.

An existing top-level `engine-bindings-v1.sqlite3`, a copied or incomplete
store, links inside it, or unexpected entries including SQLite sidecars stop
access. If another writer is active, wait for it to finish and retry. If the
conflict remains, preserve the entire profile for inspection and recovery.
Use a separate fresh profile to start over. The tool never migrates an old
database or removes an ambiguous journal. File identities must remain stable.
Ownership checks assume other processes do not tamper with the private
directory during an operation.

The confirmation detects changed inputs. It cannot authenticate a person or
protect a profile from its owner. A caller such as Pi must wait for explicit
user consent before importing or revoking. The check is a point-in-time
comparison. It neither establishes executable provenance nor checks catalog
withdrawals. No engine is installed, launched, trusted or uploaded.

### Unbinding, start authorization and uninstall are separate

`binding.py revoke` is an unbind: it clears only the active local reference for
one profile and one package SHA-256, retains that profile's stored public
package bytes, leaves other bindings in that profile and every other profile
unchanged, and never copies, modifies, moves or deletes the user's selected
file. It is not an authorization to start and not an uninstall; no engine is
installed, so this folder has no uninstall command. Any host removal of
installed artifacts is a separate host operation and must not delete the
user's original files.

A start authorization is separate from a binding. `first_launch.FirstLaunch`
keeps only one in-memory pending ticket per host session; `request` previews a
bound reference and returns that single-use `start_confirmation`, and
`confirm` consumes it for one checked handoff after explicit user consent. An
import confirmation, another session's ticket, a stale ticket, or a ticket
whose binding was revoked or changed is rejected; revoke followed by an
identical rebind still does not revive the old ticket. Discard the host session
(or replace its pending request) to cancel a pending authorization. One
profile's unbind does not alter another profile's binding, files or pending
ticket. These local tools run no engine and perform no real authorization.

Run `python3 -IBS test_binding.py -v` for the isolated fixture tests.

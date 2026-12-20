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

Run `python3 -IBS test_binding.py -v` for the isolated fixture tests.

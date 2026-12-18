# plinth-runtime

Hardware profile, resumable downloader into the plinth-core store, library layout and settings.
Contract: `docs/adr/0002-release-architecture.md`, section "plinth-runtime". Depends on
`plinth-core` only. Windows is the target; everything compiles elsewhere with the Windows-only
sources reporting "missing".

## What is in it

| Module | What it does |
|---|---|
| `hardware` | `HardwareProfile::probe()`: CPU, RAM, GPUs, CUDA driver version, per-volume space and media type, OS build, plus a Chinese `HardwareSummary` for beginners. Each field degrades on its own and `notes` says where every field came from. |
| `download` | `Downloader`: Range resume, endpoint fallback, 2 files in parallel, bounded chunk workers, streaming SHA-256, `Cas::import`, quarantine, pause/resume/cancel, progress events. |
| `library` | `Library`: the ADR "Data root" layout, `import_folder` for model folders the user already has. |
| `settings` | `SettingsStore` for `%APPDATA%\Plinth\settings.json`. |
| `progress` | `TaskProgress` events and the `ProgressSink` trait the desktop forwards as `task://progress`. |

## Hardware probe

Measured on the dev machine (RTX 5070 Ti, 3 NVMe volumes): 0.97 to 1.05 s, debug build.

* GPUs: `nvidia-smi --query-gpu=name,memory.total,memory.free,driver_version,compute_cap`
  (retries without `compute_cap` on old drivers). CUDA driver version comes from the header of
  plain `nvidia-smi` ("CUDA Version" on older drivers, "CUDA UMD Version" on newer ones).
  `PLINTH_NVIDIA_SMI` overrides the path.
* Other adapters: the display class registry key (name, driver, 64-bit `qwMemorySize`), skipping
  adapters without VRAM size (virtual displays). No free-VRAM figure for them.
* RAM, volume space and labels: `GlobalMemoryStatusEx`, `GetDiskFreeSpaceEx`, `GetVolumeInformationW`.
* Media type: the storage stack answers first, per fixed volume, through native calls
  (`IOCTL_STORAGE_QUERY_PROPERTY`: bus type NVMe, seek-penalty flag, model). Only when it cannot
  name a fixed volume does `Get-PhysicalDisk` run (one PowerShell process, killed after 1.7 s),
  joined to volumes by the disk number from `IOCTL_STORAGE_GET_DEVICE_NUMBER`. A machine whose disks
  the stack knows starts no PowerShell at all: on the Windows 11 box of issue #201 that call always
  timed out, so the probe paid its 1.7 s and the IOCTL then named all three NVMe volumes anyway.
  `PLINTH_POWERSHELL` overrides the path. The `volumes.media_type` note is `ok` when every fixed
  volume got a media type, whichever source named it, and `degraded`/`missing` only when a volume
  really stays unknown.
* CPU: registry plus `GetLogicalProcessorInformationEx` (physical core count). OS: registry
  (`ProductName` is corrected to "Windows 11" from the build number).

### Deviations from ADR 0002 (hardware)

* **No DXGI and no WMI.** The ADR says "fallback DXGI adapter list" and "WMI". DXGI needs COM
  vtables that `windows-sys` does not give. WMI `AdapterRAM` is a 32-bit field (caps at 4 GiB) and
  the first `Get-CimInstance` costs about a second on this machine (`Win32_Processor` measured at
  1.06 s cold), which blew the 2 s budget once PowerShell ran in parallel. The registry holds the same
  adapter list with a 64-bit VRAM size and answers in milliseconds. Risk: a removed adapter can
  leave a stale registry entry; entries without a VRAM size are skipped, which removes the virtual
  displays seen here, but not a stale real card.
* `Get-Partition` is not used (0.66 s here); the disk number comes from an IOCTL instead.

## Downloader

```rust
let lib = Library::open(r"D:\Plinth")?;
let dl = Downloader::new(lib, DownloaderConfig::from_settings(&settings), sink)?;
let handle = dl.start(DownloadRequest { repo: "o/r".into(), revision: "main".into(), file: "m.gguf".into(),
                                        expected_sha256: Some(lfs_oid), expected_size: Some(size) })?;
handle.pause(); handle.resume(); handle.cancel();
let outcome = handle.wait().await?;
```

1. **Dedup first.** With `expected_sha256` known and the blob in the store, nothing is downloaded;
   the file is only linked under `models/` (`AlreadyInStore`, event state `skipped`).
2. **Space check before allocation**: `size - already allocated + space_reserve_bytes` (512 MiB) against the
   volume of `downloads/`. Refused with `InsufficientSpace`, no file is created.
3. `downloads/<key>-<name>.part` is preallocated at full size. `<name>.part.json` holds the chunk
   table (bytes written per chunk), the expected hash and the endpoint. It is saved atomically at
   most once per second, after every round and on pause. A crash loses at most about a second
   of progress; bytes are only counted after they were written.
4. Chunks (16 MiB, raised so a file has at most 4096) are fetched with `Range` by at most
   `chunk_concurrency` (4, setting `downloads.range_requests`) workers per file; at most `max_parallel_files` (2, setting
   `downloads.parallel_files`) files run at once. A paused file releases its slot.
5. SHA-256 runs **in order over the contiguous written prefix while the download continues**
   (reads the `.part` file back, mostly from the page cache). After a restart it re-reads the
   already downloaded prefix once.
6. **Endpoints in order** (`hf-mirror.com`, then `huggingface.co`, or what settings say). A chunk is
   retried `retries_per_endpoint` times with backoff (a refused connection only once). When the
   retries run out, the whole file moves to the next endpoint and continues **from the bytes
   already on disk**. The file stops with `AllEndpointsFailed` only after every endpoint failed
   once without progress. Each response is checked against the expected total size
   (`Content-Range`), so a mirror serving another version of the file is rejected.
7. Success: `Cas::import(.part)` (hardlink, same volume, `expect_sha256` = our own digest), then the
   `.part` name is removed and a link is made at `models/<owner>/<repo>/<revision>/<file>`. The blob
   is referenced by `"<repo>@<revision>"` in the store index so `gc` keeps it.
8. **Mismatch:** the file moves to `downloads/quarantine/<name>.<unix>.bad` with a `.bad.json` note and
   `Error::HashMismatch` is returned. Nothing reaches the store.
9. Without an expected hash (non-LFS files, such as a plain `tokenizer.json`) the digest is computed and
   returned with `verified: false`; only the size is checked.

`lookup_file()` asks the endpoints for size and `lfs.oid` (`POST /api/models/{repo}/paths-info/{rev}`,
then the `x-linked-etag` header of the resolve redirect). plinth-hub gets the same numbers from the
tree listing and can pass them straight in.

Events: `TaskProgress { task_id, kind, state, label, bytes_done, bytes_total, rate_bps, eta_secs,
endpoint, message }`, at most every 250 ms while downloading plus every state change. States:
`queued, starting, downloading, paused, verifying, importing, done, skipped, failed, cancelled`.

### Pinned assets

`AssetRequest { name, urls, sha256, size, dest }` with `Downloader::start_asset` / `download_asset`
downloads a file that is not in a model repository (engine archives, Python, CUDA libraries): the
URLs are tried in order, the size and SHA-256 must be pinned, URLs must be https (or 127.0.0.1 for
tests), and the verified file is moved to `dest` (same volume as `<library>/downloads`). Resume,
chunking, hash check and quarantine are the model downloader's. A server that ignores `Range` gets
the file as one request. `remote::head_url` returns size, final URL and range support (HEAD, then a
one-byte range request) and `remote::init_tls` installs the ring TLS provider that reqwest 0.13
needs before the first client is built.

### Model file locks

`filelock` is the one cross-process lock protocol for model files: a lock file named after the file's identity (volume
serial number and file index on Windows, device and inode elsewhere) in the user's local app-data folder, so the same file
through another library, another path or a hard link has one lock. A start holds it shared; an upgrade, a recovery or a same-name
download replace holds it exclusive, and taking a lock re-checks that the path still names the locked file afterwards (a replace
in between is retried on the new identity). A replacement locks the new file's identity before the rename and holds both
until the entry is the new file. `materialize_into_models` refuses to replace a model an engine is running (the start's shared
lock) with "is in use: a start is loading or running it".

Lock files are tiny and reused, and nothing deletes one when it is released (another process may be waiting on that very file).
The first lock of a process sweeps the folder once before it opens its own lock file: a `.lock` file is removed only after the
sweep has taken the exclusive lock on it itself, non-blocking, and checked that the name still names the file it locked. One
another process holds, shared or exclusive, is left alone, and so is one it cannot open or prove: the lock is the proof, and a
plain delete would be no proof at all on Windows, where std opens files with `FILE_SHARE_DELETE` and the next process would
lock a new file of the same name while the holder's lock is still in force. A sweep stops at 300 ms or 5,000 entries (measured on
the maintainers' machine: 84 µs per stale lock file, 0.5 µs per entry that is not one), so a start pays that at most once and a
folder with tens of thousands of entries never delays it by seconds; the rest waits for a later start, and the report is one
`debug` line, never one per file.

`PLINTH_LOCK_DIR` moves the folder for tests and the proof scripts only, and for a reason: a throw-away library makes every
imported or converted file a new identity, so a test or proof run would otherwise add a lock file per file to the owner's real
folder (issue #20: 6,837 empty files from one day). It is read once per process, logged once at `debug` level when it is set, and
documented as internal: nothing may make the folder per-library, because one folder for every library and every process of this
user is what gives a file reached through another library or a hard link one lock.

### Known limits

* `Cas::import` always hashes the file again (ADR 0001 decision), so every download is read twice
  after the transfer: once by the in-order hasher while it arrives, once by the import. A
  `trusted_sha256` option on `Cas::import` would remove the second pass for multi-GB files; not
  changed here because plinth-core belongs to another worker.
* The store is single-writer. `Library::lock_store()` serialises downloads and folder imports
  inside one process; two processes must not write the same library at once.
* A single request cannot span endpoints: a chunk that fails halfway keeps what arrived and the
  next attempt asks for the rest.

## Library and import

Layout is ADR 0002 (`store/ models/ engines/ derived/ runs/ downloads/`, plus
`downloads/quarantine/`) and an optional `venvs/<engine>/<build>/` for repaired Python environments
(kept outside build folders so install manifests stay intact; moved with the library).
`Library::default_root(&profile)` returns `X:\Plinth` for the fixed disk
with the most free space.

A cross-volume library move copies and checks every file into a staging folder next to the target, reconciles
files added, removed or replaced in the still-live source while the copy was running, compares source and
staging by content digest, and then renames staging into place. The source folders are never hidden, renamed
or deleted: writers outside Plinth cannot be excluded, so a final digest is not treated as mutual exclusion.
The old managed folders stay at their original path and are reported in `left_behind`. An existing empty target
directory is moved aside under a short unique sibling name with an atomic no-replace rename before publication;
after a successful commit it is removed only non-recursively, and if late writes or a refused cleanup keep it, that
actual sibling path is added to `left_behind` (and to the Done progress event) while the source list and committed
state stay intact. A failure or cancel before publication removes only the staging folder and leaves the source and
any target content untouched; a failed publish that cannot restore the displaced target keeps the original error and
reports the surviving directory path on the Failed progress event. Publication is the commit point, and the published
target is never recursively deleted or overwritten.

`Library::import_folder(src)`: each file is hashed once and hardlinked into the store (`Cas::import`,
copying forbidden). A file that cannot be linked (other volume) is hashed in place and referenced.
The source is never moved, renamed or written; its only change is a higher link count. Output:

* `models/local/<folder>/imported/plinth.manifest.json`: a plinth-core `Variant` (`id`
  `local/<folder>`, `variant: custom`, quant name guessed from the file names, roles guessed from names,
  `engines: []` until plinth-hub or plinth-engines fill it in).
* hardlinks of the store blobs under their relative paths next to the manifest;
* `plinth.import.json`: the files that are only referenced in place (absolute path, size, hash).
* `derived/.model-digests.json` (module `digests`): the SHA-256 of each file this import hashed, with the size and modification
  time the file had then. The downloader writes the same record for a file it downloaded and hashed. A digest answers for a file
  only while its path, size and modification time are those; a copy, a restored backup or an edited file has no entry, and the
  manifest next to a file is never a record of this kind. The time is kept to the nanosecond (`mtime_ns`), so a change within the
  same millisecond is a different version. Size and time detect a file of another size, a file written in place, a copy and a
  restored backup; they do not detect a same-size file whose time was set back to the recorded one (`touch -r`, `rsync -t`, a
  copy tool that keeps times), a change inside a coarse file system clock (1 or 2 seconds), or a moved clock. Only reading the
  bytes settles those. An entry of an earlier version has only `mtime_ms`; it is not trusted, the file counts as not hashed and
  is read again. The older `derived/.source-verified.json` (milliseconds too) is no longer read.

Not in the ADR, chosen here: the `local/<folder>/imported` path for folders without an owner,
repo or revision.

## Settings

`%APPDATA%\Plinth\settings.json`: `library_roots`, `active_library`, `endpoints`, `proxy`,
`hf_token`, `gateway_port` (17870), `language` (`zh-CN`), `telemetry` (always `false`), and three
engine numbers: `conversion_working_set_mib` and `conversion_private_mib` (a conversion program's
working-set and private-memory ceilings) and `engine_ready_timeout_secs` (how long a start may take to
become ready). `0` in any of them is Plinth's own default (half the installed RAM / 8 GiB / 1800 s), and
`EngineLimits::read()` hands them to `plinth-engines` without opening the credential store. Atomic
save, unknown fields ignored, `Debug` hides the token. `SettingsStore::at(path)` for tests; only
`default_location()` looks at `%APPDATA%`.

## Tests

`cargo test -p plinth-runtime` (130 tests: 86 in the library, 44 in `tests/`). Downloader tests run against a local HTTP server with
fault injection (`tests/common`): Range resume after a simulated crash, fallback across endpoints
without restarting from byte 0, unreachable first endpoint, both endpoints down, hash mismatch
quarantine, no space, pause/resume/cancel, slot release on pause, 2-file and chunk concurrency
bounds, Range-less servers. Set `TEMP`/`TMP` to a folder on the drive you want the scratch files on.

CLI: `plinth hw [--json]`, `plinth download <repo> <file> --library <dir> [--endpoint URL]...`,
`plinth library import <folder> --library <dir>`.

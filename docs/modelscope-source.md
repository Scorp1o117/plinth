# ModelScope as a model source (0.1.8, P0-C)

ModelScope (`modelscope.cn`) is now a full model source beside Hugging Face: it can be searched, its
repositories can be probed, and a plan can be made from its files and hashes. Hugging Face stays the
identity authority while it answers. This page records the endpoints and limits the code relies on,
the source rules, and the gaps that remain.

## Endpoints used

All are public for public repositories; no token is needed. A saved ModelScope token is sent as
`Authorization: Bearer` to the ModelScope origin only, never to Hugging Face, a mirror, or the CDN a
redirect points at.

| Purpose | Request | Answer shape |
|---|---|---|
| Search GGUF models | `GET {base}/openapi/v1/models?search=<utf-8>&page_number=1&page_size=N&sort=downloads&filter.library=gguf` | `{"success":true,"data":{"models":[...],"total_count":N}}` |
| Repository metadata | `GET {base}/openapi/v1/models/{owner}/{name}` | `{"success":true,"data":{downloads,likes,tasks,tags,gated,private,...}}` |
| Branches and tags (commit) | `GET {base}/api/v1/models/{owner}/{name}/revisions` | `{"Code":200,"Data":{"RevisionMap":{"Branches":[{"Revision":"master","Sha":"<40 hex>"}],"Tags":[]}}}` |
| File list | `GET {base}/api/v1/models/{owner}/{name}/repo/files?Revision={rev}&Recursive=true[&Root={dir}]` | `{"Code":200,"Data":{"Files":[{"Path","Type","Size","Sha256","Revision"}]}}` |
| Small file / header bytes | `GET {base}/models/{owner}/{name}/resolve/{revision}/{path}` | the file; LFS answers 302 to a signed CDN that honours `Range` |

Fallbacks: if the OpenAPI detail is missing on an older deployment, the legacy
`GET {base}/api/v1/models/{owner}/{name}` is read (`Data` fields). If the file list answers 404 for a
revision, the source reports that and the next source in the order may serve, but no different
revision is substituted.

## Branch and revision rules

- ModelScope's default branch is `master`. A file listing asked for `main` (or nothing) is asked for
  as `master`; a download address keeps the revision as written because both names resolve there.
- A commit is a 40-hex SHA and is asked for as written.
- A branch or tag is resolved to its commit through `revisions` before the plan is made. The plan
  then names that commit as its revision, so a moving branch cannot change the files between the
  plan and the download.
- Unlike Hugging Face, ModelScope's file listing carries `Sha256` for plain files too, not only for
  LFS objects. That digest is the identity a ModelScope-authority plan is checked against.

## Source order and identity authority

The four settings orders (`huggingface_only`, `huggingface_first`, `modelscope_first`,
`modelscope_only`) keep their meaning. In addition:

- **Authority.** The plan's sizes and SHA-256 come from one registry: Hugging Face while it answers,
  unless the person chose `modelscope_only` or named a ModelScope repository (`modelscope:…`,
  `modelrepo:…`, a `modelscope.cn/models/…` page, or a ModelScope card). If Hugging Face cannot
  answer and the order names ModelScope, ModelScope becomes the authority and the report says why.
- **Per-file source.** When both registries are used, each file is taken from the first source in the
  order whose listing has the same path, the same size and the same SHA-256 as the authority. A
  missing file, a different size, a different hash or no published hash on the secondary side is
  refused, never used silently; the file falls back to the authority's source and the plan records
  `{from, to, reason}` per file plus a grouped `source_notes` list. An explicit ModelScope address
  locks the download to ModelScope so it cannot fall back to a same-named Hugging Face repo.
- **Verification.** The downloader's expected SHA-256 is always the authority's. A byte mismatch is
  retried from the next source once and then quarantined; nothing unverified enters the store.
- **Native packs.** `.strata` / `.basalt` packs and engine builds stay Hugging Face/GitHub downloads.
  A ModelScope layout is still scanned for them (so a card says what the repository holds), but a
  native-pack plan from ModelScope is refused with that reason.

## Companion discovery

Companion classification is registry-neutral and works on a ModelScope listing: split shards
(`-00001-of-000NN`), `mmproj` projectors, MTP/draft heads (`MTP/`, `mtp-`, `eagle`), PLE tables
beside a `.strata` pack, safetensors shards, native packs and config files. The probe reads only file
lists, small config files and GGUF/safetensors headers over `Range`, exactly as it does on Hugging
Face, so quantisation, parameter counts, memory plans and engine verdicts are the same.

## Limits

- A single `repo/files` answer is capped at **3000 entries** and is silently truncated beyond that.
  The client re-lists the repository one folder at a time (`Root=`) until it sees a short answer. A
  single directory with more than 3000 direct entries cannot be enumerated; the plan is then known
  to be incomplete rather than given a made-up hash.
- Search is one page per registry (`page_size` up to 50 here; the API caps `page_number * page_size`
  at 3000). The client uses `sort=downloads` and `filter.library=gguf`. The app searches both
  registries whichever download order is set (except `modelscope_only`), so a ModelScope-only model
  is discoverable; each card carries the registry it came from and picking it makes that registry
  the plan's explicit address.
- No live-network test runs in CI. Fixtures cover the search envelope, detail, legacies, file list,
  shard/companion grouping, probe over a fake ModelScope endpoint, and the source-assignment rules.

## Gaps

- ModelScope publishes no `base_model:quantized:<repo>` relation, so the “GGUF variants of this
  safetensors model” discovery is empty for ModelScope; free-text search is the way to find them.
- The OpenAPI detail carries no commit; it is resolved with a second request to `revisions`.
- ModelScope has no native pack distribution in Plinth; those remain Hugging Face/GitHub only.
- The source note reasons are codes translated by the app; a third registry would need its own
  adapter behind `plinth_hub::registry::RepoApi`.
- ModelScope's `revision` query on file pages and its `/file?FilePath=` page shape are parsed, but
  other page routes (dataset/studio URLs) are not addresses Plinth accepts.

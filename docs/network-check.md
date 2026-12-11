# The network check (0.1.8)

Plinth reaches three unrelated kinds of source, and a network that blocks one usually leaves the others alone:

| Journey | Sources |
| --- | --- |
| Models | the Hugging Face endpoints (`endpoints`, `hf-mirror.com` first by default) and the ModelScope bases (`modelscope_endpoints`), walked in the order `source_order` names |
| Engines | `github.com` release assets and `api.github.com` digests, through the ordered `github_mirrors` (`<mirror>/<official url>`) |
| App updates | the ordered manifest channel of `docs/update-channel.md`: the legacy `update_endpoint`, the person's `update_sources`, the GitHub release asset and the signed copy on Pages |

A person in a network where `huggingface.co`, `github.com` and both update manifests are out of reach otherwise learns
that one of them is dead only when a download, an install or an update fails, and the failure text names one source.

The network check turns that into one screen: a check that tries every source and a suggested order, which stays a
suggestion until the person asks for it.

## What it probes

One request per source, in parallel, with a short timeout (4 s on the settings page, 2.5 s for the first-run line; both
clamped to 0.8–15 s):

| Group | Address | A usable answer means |
| --- | --- | --- |
| model | `{endpoint}/api/models?limit=1` | the search/listing API answered with 2xx |
| model | `{modelscope base}/` | the host answered 2xx |
| engine | `https://api.github.com/repos/{repo}/releases/latest` | the checksum/version API answered |
| engine | `https://github.com/{repo}/releases/latest` | the release page answered |
| engine | `{mirror}/https://github.com/{repo}/releases/latest` | the mirror answered for that official address |
| update | every manifest URL of the update channel | a 2xx whose first bytes are a JSON object |
| update | (a page that is not a manifest) | never counted as a source (`fallback`) |

The ModelScope base is asked for its root, not for a listing: `GET /api/v1/models/{owner}/{name}/repo/files` needs a
repository id, and a probe is not a download. A row therefore means "this base answered", not "this base can plan a
model".

The response is a report: one row per source with the address, the state, the HTTP status, the milliseconds and the
method; plus the suggestion. A state is one word, and the interface words it and its advice in its own language:

| State | Meaning | What the row advises |
| --- | --- | --- |
| `ok` | 2xx, and for a manifest a JSON body | usable |
| `blocked` | no answer: timeout, refused connection, DNS, TLS | check the network or the proxy, or move the source down |
| `wrong_address` | answered, but not with what this source serves (404, HTML where a manifest belongs) | check the address |
| `throttled` | 429 | try later, or another source |
| `needs_token` | 401/403 | save a token, then check again |
| `server_error` | 5xx | try later, or another source |
| `skipped` | not probed this time | — |

The check never fails as a whole: a failed request is a row. A probe never sends a token, never shows userinfo or a query
in a row's URL, and reads at most two kilobytes of an answer.

## What it suggests

`plinth_runtime::netdiag::recommend` is pure and tested from fixtures:

- **Usable sources first, in their configured order; the rest after them.** Nothing is invented: a suggestion only
  reorders what is configured.
- **Model sources.** With both registries usable, the chosen order stays exactly as chosen. With Hugging Face unusable and
  ModelScope usable, a Hugging-Face-only order becomes `modelscope_first`. With ModelScope unusable and Hugging Face usable,
  a ModelScope-only order becomes `huggingface_only`. With nothing learned, nothing is narrowed.
- **GitHub mirrors are reordered, never added and never removed.** A mirror that timed out can still be the one that works
  a minute later, and deleting the person's entry is not this rule's business. An empty list stays empty, so no mirror is
  ever introduced.
- **No region is inferred.** The interface language, the locale and the clock decide nothing; only a real answer makes a
  source usable. An international PC is told that nothing needs changing and keeps the defaults.
- **Every journey without a usable source adds the manual paths** to the result: import a local model folder, copy the
  official download addresses, install an engine build from a file, or update Plinth by hand. When nothing is usable the
  result is `offline` and all four are offered — there is no dead end.

## What writes, and when

Only a click. `Recommendation` is data; the settings are written by the ordinary `settings_set` path with the four lists
and `network_source: "detected"` in one patch. `Settings::network_source` records `default`, `detected` (the person
applied a suggestion) or `manual` (the person typed or reordered a list), and the settings screen shows it. A later check
never claims or replaces either choice: it reads the lists, proposes, and waits.

On the first start the welcome page runs the same check with a shorter timeout, in the background: the wizard's buttons
work whether or not it has answered. It shows one short line and, when the suggestion differs, "use the suggested order"
and "keep it for now". The result is kept in `desktop-ui.json` (`network_first_run`) so a later start does not probe again
by itself; Settings › Network can always run the check again.

`PLINTH_NO_MIRROR` is honoured: with it set, no mirror is probed and none is used, exactly as the engine installer already
behaves.

## What this does not do

- It does not trust a mirror with anything. A mirror remains a byte carrier; the checksums, signatures, sizes and host
  rules of `docs/network-audit-china-no-vpn.md` §6 are untouched, and no new source is added to any download.
- It does not switch a source on its own, and it does not reorder an update channel; the update sources and their order
  are shown per source, and `docs/update-channel.md` owns their rules.
- It does not prove that a model can be downloaded: a reachable base can still refuse a specific repository, and the
  download or the prepare page reports that where it happens.

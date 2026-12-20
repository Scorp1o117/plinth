# Local engine package catalog

Run `python -IBS -m unittest discover -s scripts/plugin_market -v` from the
repository root with Python 3.10 or newer. No dependencies or network are needed.

This single-threaded fixture simulates discovery and package transfer. It has
no service, disk store, installer or connection to Plinth's trust decisions.
The host supplies distinct mock accounts. The first successful submission
reserves an exact, case-sensitive ID for its author for this catalog's lifetime.
Withdrawing a version hides it and permanently reserves its key in that catalog.

```python
from scripts.plugin_market.catalog import Account, Catalog

alice, bob = Account("alice"), Account("bob")
market = Catalog([alice, bob])
entry = market.submit(alice, exported_bytes, expected_sha256)
# Bob needs only the share string, e.g. alice/firefly-demo@1.0.0.
preview, original_bytes = market.fetch(entry.share)
local = market.offline(original_bytes)
```

- The v1 JSON envelope contains id, version, name, kind (engine), schemaVersion
  (1) and an opaque engine object. Only the author tools handle engine semantics.
  Share components start with an ASCII alphanumeric and allow letters, digits,
  dot, underscore, plus and hyphen. No latest-version resolution occurs.
- The catalog hashes the original bytes, including whitespace. A computed hash
  alone leaves `digest_checked` false. Matching an expected digest or the local
  index sets it true. This provides no authentication of the digest provider.
- `source` records catalog or offline retrieval. Offline previews identify the
  catalog author only on exact byte-digest match. An unknown version stays
  unattributed. Offline withdrawal checks see only this catalog's history.
- `verified` stays false even on a match. No signature, author identity outside
  the simulation, engine compatibility or runtime behavior has been verified.

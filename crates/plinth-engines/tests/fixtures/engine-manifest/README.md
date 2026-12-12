# Test keys and fixtures of the signed engine manifest

**Test key only.** Nothing here is a release key, and none of it may be used to sign a document a released Plinth will
accept. The release key `A7C4E2D19B6F3058` is what `PINNED_KEYS` in `crates/plinth-engines/src/engine_manifest.rs`
carries; the tests here check their documents against test key A below, never against it (see
`docs/engine-manifest.md`, "What is left").

| File | What it is |
|---|---|
| `keys/test-key-a.pub` / `.key` | the key the fixtures are signed with (id `8B4C0D1E2F3A4B5C`, `FIXTURE_TEST_KEY` in the module's tests) and its private half, committed so the fixtures can be reproduced. It is **not** the release key and no released Plinth accepts it |
| `keys/test-key-b.pub` / `.key` | a second key, used to prove that a document signed by an unknown key is refused and that a rotation is adopted only from a trusted document |
| `engine-manifest.json` + `.minisig` | the good document: key A, sequence 7, a llama.cpp, a Strata, a PolyStrata and a Basalt version. Its llama.cpp CUDA 13 files carry exactly the sizes and SHA-256 of `llama_cpp::catalog`, which `engine_manifest::tests::the_fixture_carries_the_pins_plinth_itself_has` asserts |
| `tampered.json` | `engine-manifest.json` with one checksum changed, signed by A — the signature no longer matches (what a mirror must not be able to do) |
| `signed-by-other-key.json` + `.minisig` | the good document signed by key B: refused while B is not trusted |
| `rotation.json` + `.minisig` | key A, sequence 8, `next_keys` naming B: accepted, and B becomes trusted afterwards |
| `replay.json` + `.minisig` | key A, sequence 3: refused once sequence 7 has been accepted |
| `expired.json` + `.minisig` | key A, `expires_at` in 2020: skipped |
| `schema-99.json` + `.minisig` | key A, `schema: 99`: skipped with "update Plinth" |
| `two-checksums.json` + `.minisig` | key A, one file listed under two versions with different checksums: the document cannot be used at all |
| `wrong-comment.json` + `.minisig` | the good document, signed by A with `sequence:99` in the trusted comment: refused, because the comment must name the sequence the document carries |

To make a new fixture:

```sh
cd crates/plinth-engines/tests/fixtures/engine-manifest
node ../../../../../scripts/engine-manifest.mjs sign <file>.json keys/test-key-a.key --pub keys/test-key-a.pub
```

The documents are signed over their exact bytes: editing one by hand after signing invalidates it, which is the point.

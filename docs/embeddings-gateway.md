# Embeddings client compatibility matrix

These are HTTP contract cases for the Plinth gateway. Each column names a test in
`crates/plinth-engines/tests/embeddings_gateway.rs`. The test client uses reqwest
with proxies disabled. The upstream is the Cargo-built Plinth fake engine on loopback.
No client SDK or inference engine is certified by this matrix.

| Client request or condition | `single_backend_embeddings` | `published_embeddings` |
| --- | --- | --- |
| Text input, including Unicode, with explicit float format | One indexed vector | Same |
| Two texts or two token arrays | Two distinct vectors in input order | Same |
| Flat token array with base64 format | One unchanged base64 string | Same |
| Dimensions, user, unknown extension and encoded query | Preserve JSON values and query | Same |
| Access key in Bearer or x-api-key | Accept, strip credentials before forwarding | Same |
| Cookie and proxy authorization alongside Bearer | Absent upstream | Same |
| Missing key, wrong key or management key | 401 with key_required | Same |
| Fake upstream rejects omitted input | 422 with complete upstream error object | Same |
| Alias and model_alias | Active backend only | Select alpha or beta and preserve body model |
| Path selects alpha while body names beta | Outside this case | Route to alpha, preserve beta in body |
| Unknown model or path alias | Outside this case | Distinct 404 codes |
| Alpha stopped | Outside this case | 503 for alpha, beta still answers |

The success checks include list and item object types, model, usage, index and
vector values. The fake engine adds a test-only probe for the received JSON,
query and presence of credential headers. Its token counts, dimensions and error
policy are synthetic. Real vector quality, client-side decoding, LAN access,
automatic loading and SDK version compatibility are outside these tests.

Run in a disposable loopback-only environment with a populated offline cache
and an empty user profile.

```sh
cargo test --locked --offline -j1 -p plinth-engines --test embeddings_gateway -- --test-threads=1
```

## Rerank

`POST /v1/rerank` forwards native requests to a running backend. The tested
shape follows the [llama.cpp server routes](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/server.cpp)
and [response formatter](https://github.com/ggml-org/llama.cpp/blob/master/tools/server/server-common.cpp).
Use a backend configured for reranking. The gateway does not start a model,
convert embeddings into scores, or retry another endpoint.

| Case | Expected HTTP behavior |
| --- | --- |
| Query, ordered documents, top_n and encoded query string | Pass through unchanged to the selected engine |
| Ranked subset | Preserve results in engine order, including original indices and relevance_score |
| Missing access key or management key on inference | 401 with key_required |
| Bearer access key with cookie | Neither credential reaches the fake engine |
| Fake engine rejects empty documents under x-api-key access | Preserve status 400 and the entire error object |
| Explicit unknown model, even with one backend | 404 with model_not_found |
| Registered model_alias or explicit /i/alpha/ path | Resolve alias, path wins, body model stays unchanged |
| Unknown path alias | 404 with instance_unknown |
| Client disconnects during a partial body | Release the selected instance queue slot |
| Stopped alpha, running beta | 503 for alpha, beta still answers |

Run the command above for both matrices. Append `rerank::` after
`--test-threads=1` for just the two rerank tests. The synthetic ranking and
error exercise transport only. Engine support and scoring accuracy require
separate validation. Other endpoint spellings are outside this contract.

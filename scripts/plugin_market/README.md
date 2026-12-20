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

## Preview a share or offline package / 预览分享或离线包

From the repository root, use Python 3.10+ and a shell with byte-preserving
input redirection (POSIX shell or Windows cmd.exe). Both examples use a
fictional local profile. The demo catalog contains only the bundled Firefly.
在仓库根目录用 Python 3.10 及以上版本运行。以下命令适用于 POSIX shell 或
Windows cmd.exe，均使用虚构的本地参数。演示目录只收录随仓库提供的 Firefly。

```sh
python -IBS scripts/plugin_market/preview.py alice/firefly-demo@1.0.0
python -IBS scripts/plugin_market/preview.py - 0158f62eb1f3a003d5d24c978be691bff8c136e31328135272aff00ba3f43e81 < tools/engine-package/firefly.json
```

Use a pinned share or pass the original bytes on stdin with an independently
obtained SHA-256. Append one quoted [profile JSON](../../tools/engine-package/README.md)
argument to replace the demo values. Keep paths private in shell history and
output. Both routes use the author tool to validate and preview the same bytes.
For an existing in-memory catalog use `preview(market, share, profile)` or
`preview(market, raw, profile, expected=digest)` from `scripts.plugin_market.preview`.
Each CLI invocation starts fresh, so it cannot see withdrawals in another process.

分享标识必须带版本。离线包通过标准输入传入原始字节，另需提供独立取得的 SHA-256。
可在命令末尾追加一个用引号包裹的 [profile JSON](../../tools/engine-package/README.md)
参数替换演示值，注意命令历史和输出中的本地路径。两种入口都将核对过的同一份字节
交给作者工具校验和预览。每次命令都会新建目录，只有同一目录内的撤回记录生效。

`source` shows how the bytes arrived. `digest_checked` means their hash matched.
The author is simulated and `verified` stays false. Nothing is installed or run.
`source` 表示获取途径，`digest_checked` 表示摘要匹配。作者为模拟身份，
`verified` 始终为假，包未经官方验证，预览不会安装或运行引擎。

Run the cross-module tests / 运行跨模块测试
`python -IBS scripts/plugin_market/test_preview.py -v`.

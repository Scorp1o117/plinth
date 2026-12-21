# Local engine package catalog

Run `python -IBS -m unittest discover -s scripts/plugin_market -v` from the
repository root with Python 3.10 or newer. No dependencies or network are needed.

The default in-memory fixture simulates discovery and package transfer. It has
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

## Private test catalog across processes / 跨进程私有测试目录

Use `private_catalog.py` with an **absolute, unused** directory path in a
private local parent. Only `init` creates it. Choose a filesystem with stable
file identities, hard links, locking and atomic replacement. Use a separate
test profile and inert file outside the catalog. In a POSIX shell, set
`DIR`, `PROFILE` and `FILE` first. Each line runs a new process.
使用私有本地目录下尚不存在的绝对路径作为 `DIR`。只有显式初始化才创建目录。
另选目录外的测试配置目录和无执行用途的普通文件作为 `PROFILE`、`FILE`。

Initialization prepares a private sibling and requires exclusive directory
rename (Windows, Linux renameat2 or macOS renamex_np). If publication fails,
retry after correcting the cause while the destination is absent. Preserve any
old partial directory or ambiguous staging files for inspection. Use a fresh
path if the destination is occupied.
初始化在同级私有目录内完成，要求系统支持无覆盖重命名。发布失败后，若目标仍不存在，
排除故障即可原路径重试。保留旧残件或归属不明的暂存文件供检查，目标被占用时另选路径。

```sh
market() { python3 -IBS scripts/plugin_market/private_catalog.py "$DIR" "$@"; }
market init
SHA256=0158f62eb1f3a003d5d24c978be691bff8c136e31328135272aff00ba3f43e81
market submit alice "$SHA256" < tools/engine-package/firefly.json
market search firefly
market preview "$PROFILE" "$FILE" alice/firefly-demo@1.0.0
market withdraw alice alice/firefly-demo@1.0.0
```

Before withdrawal, `market fetch alice/firefly-demo@1.0.0` emits the exact
exported bytes. For import after explicit consent, use the same arguments
as preview with `market import` and append `--confirm "$TOKEN"`. Use
`- "$SHA256"` and redirect the original bytes on both calls for offline input.
After withdrawal both routes reject the old confirmation. The version stays
reserved. Existing bindings, selected files and offline copies remain intact.
撤回前可用 `fetch` 获取原包。明确确认后才能用相同参数和确认值导入。
同一目录撤回后，分享与离线入口均拒绝旧确认，版本仍保留，已有引用和文件不受影响。

To compare an update or rollback, supply the **current** profile, selected file
and bound package digest, then the exact target share in this catalog.

```sh
market compare "$PROFILE" "$FILE" "$CURRENT_SHA256" alice/firefly-demo@2.0.0
```

`change` compares IDs, versions and bytes without sorting version labels.
`current.source` is unknown. An exact `catalog_match` reports only this catalog's
claim and withdrawal status. A null match leaves that status unknown.
`target.author` is a simulated account. Digest checks do not authenticate it
or verify the engine. A withdrawn target remains visible here for comparison
only. This command keeps the old binding and returns no confirmation token.
Import and removal still require separate consent.

比较更新或回滚时，先填当前配置、所选文件和当前绑定包的摘要，再指定目标分享标识。
版本号不自动排序。旧包原始来源未知，摘要相同只表示本目录有对应记录，没有匹配时
无法判断撤回状态。作者是模拟账户，摘要一致不能证明身份或引擎已验证。已撤回的目标
只能查看变更。比较保留旧绑定，不生成确认值，导入和解绑仍需分别同意。

Commands lock this catalog through the entire operation, including binding
commit. Retry a busy command. Preserve a conflicting or damaged directory for
inspection. The checksum detects accidental damage, not forgery or rollback
by its owner. Actor names simulate users under one OS account. No authentication,
network or cross-catalog withdrawal service is provided. Always reopen the same
directory. The standalone demo below has no access to this history.
占用时请重试。冲突或损坏时请保留现场。作者名仅模拟身份，校验不能防范目录所有者
伪造或回滚。撤回只对同一目录有效，不会同步至其他目录或下方的独立演示。

Run `python3 -IBS scripts/plugin_market/test_private_catalog.py -v`.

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

## Confirm a local reference / 确认本机引用

Choose an existing private profile directory and an absolute regular file
outside the [binding store](../../tools/engine-package/README.md). Preview reads
and hashes the selected file without running it or writing the profile. The
parameter example is separate from the file selection. Keep paths and output
private. Stop after preview to cancel.
选择已有的私人配置目录和存储区外的普通文件绝对路径。预览只读取所选文件计算摘要，
不执行文件或写入配置。示例参数不会替你选择文件。请保密本地路径和输出，取消时停在预览即可。

```sh
python -IBS scripts/plugin_market/link.py preview "$PROFILE" "$FILE" alice/firefly-demo@1.0.0
```

Review the source, version, digest, parameters, profile and file. Only after
explicit consent, copy the full `confirmation` into `TOKEN` and repeat the same inputs.
核对来源、版本、摘要、参数、配置目录和文件。仅在明确同意后，将完整的
`confirmation` 复制到 `TOKEN`，使用相同输入导入。

```sh
python -IBS scripts/plugin_market/link.py import "$PROFILE" "$FILE" alice/firefly-demo@1.0.0 --confirm "$TOKEN"
```

For offline bytes replace the share in **both** commands with `- "$SHA256"`
and append `< "$PACKAGE"` to each. Optional parameter JSON goes before
`--confirm`. Import checks the current catalog again. Use `link.plan` and
`link.confirm_import` with the same live catalog for withdrawal history.
The CLI creates a fresh demo per call. Confirmation detects changed inputs
and grants no trust or authentication.
离线包须在两条命令中都用 `- "$SHA256"` 替代分享标识，并在各自末尾添加
`< "$PACKAGE"`。导入时重新核对当前目录。跨操作检查撤回需传入同一内存目录，
命令行每次重建演示目录。确认值仅检测输入变化，不授予信任或认证身份。

To remove only the local reference after consent, use the package digest.
The original bytes and engine file remain. 明确同意后用包摘要撤销本机引用，保留原包和引擎文件。

```sh
python -IBS scripts/plugin_market/link.py revoke "$PROFILE" "$SHA256" --confirm
```

Focused tests / 定向测试 `python -IBS scripts/plugin_market/test_link.py -v`.

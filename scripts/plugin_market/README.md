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
test profile and inert file outside the catalog.
使用私有本地目录下尚不存在的绝对路径作为 `DIR`。只有显式初始化才创建目录。
测试配置目录和不执行的普通文件均放在目录外。

Initialization prepares a private sibling and requires exclusive directory
rename (Windows, Linux renameat2 or macOS renamex_np). If publication fails,
retry after correcting the cause while the destination is absent. Preserve any
old partial directory or ambiguous staging files for inspection. Use a fresh
path if the destination is occupied.
初始化在同级私有目录内完成，要求系统支持无覆盖重命名。发布失败后，若目标仍不存在，
排除故障即可原路径重试。保留旧残件或归属不明的暂存文件供检查，目标被占用时另选路径。

### From an author template to a rollback / 从作者模板到回滚

Use a fresh interactive Bash shell on Linux at the repository root. Run one block at
a time and stop on error. Alice and Bob are two private directories under
**one OS account**. Nothing is uploaded. Import binds an inert file and does
not authorize execution. Keep the temporary paths and preview output private.
在仓库根目录打开新的 Linux Bash 终端，逐段执行，遇错即停。Alice 和 Bob 是
**同一系统用户**下的两个独立配置目录。投稿仅写入本地模拟目录。导入只绑定示例
文本文件，不授权运行。请勿外传临时路径和预览输出。

```sh
WORK=$(mktemp -d "/tmp/Firefly demo.XXXXXXXX")
DIR="${WORK:?}/private catalog"
ALICE="$WORK/Alice profile"
BOB="$WORK/Bob profile"
mkdir "$ALICE" "$BOB"
FILE="$BOB/inert file"
printf '%s\n' 'demo only' > "$FILE"
market() { python3 -IBS scripts/plugin_market/private_catalog.py "$DIR" "$@"; }
author() { python3 -IBS tools/engine-package/author.py "$@"; }
binding() { python3 -IBS tools/engine-package/binding.py "$@"; }
submit_package() {
  local who="$1" digest="$2" package="$3" plan token
  plan=$(market submit-preview "$who" "$digest" < "$package") || return 1
  printf '%s\n' "$plan"
  printf '%s' 'Paste submission confirmation or press Enter to cancel / 粘贴投稿确认值或回车取消 > '
  IFS= read -r token && test -n "$token" &&
    market submit "$who" "$digest" --confirm "$token" < "$package"
}
market init
author template > "$ALICE/draft.json"
author check < "$ALICE/draft.json"
```

Export both versions from the [author tool](../../tools/engine-package/README.md).
Only the package version changes. Hash the exact output, including any whitespace.
用作者工具从同一模板导出两版，仅修改包版本。对导出原件计算摘要，保留所有空白字符。

```sh
export_version() {
  python3 -IBS -c 'import json, sys
draft = json.load(sys.stdin)
draft["version"] = sys.argv[1]
print(json.dumps({"package": draft, "local": {}}))' "$1" < "$ALICE/draft.json" |
    author export > "$ALICE/$1.json"
}
export_version 1.0.0
export_version 2.0.0
H1=$(sha256sum < "$ALICE/1.0.0.json" | cut -d ' ' -f 1)
H2=$(sha256sum < "$ALICE/2.0.0.json" | cut -d ' ' -f 1)
submit_package alice "$H1" "$ALICE/1.0.0.json"
market search firefly
```

Before exporting, the optional read-only `export-preview` action in the author
entry (`pi_author.py export-preview`, or `author.py export-preview` with the
package/local export request) reports the recommended export filename (a safe
basename `<id>-<version>.json`; if its first dot-separated component is a
Windows reserved device name — `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9` or
`LPT1`–`LPT9`, matched case-insensitively — it is prefixed with `engine-`,
so `con.demo` becomes `engine-con.demo-1.0.0.json` while other names stay
unchanged), UTF-8 byte count and SHA-256 of the bytes `export` would return,
plus the validated public package. It writes no file and leaves the existing
`describe`/`export` contracts unchanged; compare `sha256` with
`describe.package_sha256` and with the saved export bytes, save the unchanged
export text under the returned recommended basename (or another chosen
filename; bytes and `sha256` are unchanged), and use that same file for
`submit_package`.
导出前可选用作者条目的只读 `export-preview`（`pi_author.py export-preview`，或使用
package/local 导出请求的 `author.py export-preview`），查看 `export` 将返回字节的
建议文件名（安全基名 `<id>-<version>.json`；若其首个点分隔段为 Windows 保留设备名
`CON`/`PRN`/`AUX`/`NUL`/`COM1`–`COM9`/`LPT1`–`LPT9`，按大小写不敏感匹配并加
`engine-` 前缀，例如 `con.demo` 变为 `engine-con.demo-1.0.0.json`，其他名称不变）、
UTF-8 字节数和 SHA-256，以及已校验的公开包。它不写文件、不改既有 `describe`/`export`
契约；用 `sha256` 对照 `describe.package_sha256` 与保存后的导出字节，将未改动的导出
文本按返回的建议文件名（或自选文件名，字节数与 `sha256` 不变）保存，并用同一文件执行
`submit_package`。

```sh
printf '%s' '{"overrides":{"version":"2.0.0","formats":["gguf"]}}' |
  python3 -IBS tools/engine-package/pi_author.py export-preview
# stdout: action "export-preview", filename "firefly-demo-2.0.0.json",
# bytes and sha256 matching the unchanged bytes returned by export.
# Windows reserved first segments get an engine- prefix
# (con.demo -> engine-con.demo-1.0.0.json); normal names stay unchanged.
```

`submit_package` first runs read-only `submit-preview`, which prints the public
author, source, version, exact shared identity and package SHA-256 plus a
single submission `confirmation` without writing the catalog. Paste that value
only after reviewing the public fields; a blank line cancels and changes
nothing. `submit ... --confirm TOKEN` reuses the existing submission path and
writes only when the token matches the current catalog, author and package;
wrong or stale tokens are rejected with no write. The legacy direct
`market submit AUTHOR SHA256 < file` form remains available for existing
callers; the preview/confirm step is the recommended user flow.
`submit_package` 先执行只读 `submit-preview`，输出公开作者、来源、版本、精确分享标识、
包 SHA-256 与一次投稿 `confirmation`，不写入目录；核对公开字段后再粘贴该确认值，
空行取消且不改变任何内容。`submit ... --confirm TOKEN` 复用既有投稿路径，仅当确认值
匹配当前目录、作者与包时写入；错误或过期的确认值以不写入拒绝。原有直接
`market submit AUTHOR SHA256 < file` 形式仍保留给既有调用，推荐用户使用预览/确认步骤。

Save exports byte-for-byte. The `export-preview` `bytes`/`sha256`,
`describe.package_sha256` and `submit-preview` digest all identify the exact
compact UTF-8 bytes `export` produces, not a whitespace- or escape-normalized
JSON digest: Chinese and non-BMP characters are multi-byte UTF-8, request JSON
`\uXXXX` escapes decode to those characters, and no trailing newline is added.
A CRLF/LF or ASCII-escaped copy has a different raw digest even when its PEC or
decoded package is identical. Windows editors may add CRLF, a trailing newline
or a UTF-8 BOM: passing the preview digest for those changed bytes fails with
`package digest mismatch`; a CRLF/LF or escaped copy is accepted by
`submit-preview` only with the digest of its actual bytes, showing that
different raw digest and confirmation, while a UTF-8 BOM is rejected as
`expected UTF-8 JSON` even with its own digest. Keep the export unchanged as
UTF-8 without BOM or extra line endings.
请逐字节保存导出原件。`export-preview` 的 `bytes`/`sha256`、
`describe.package_sha256` 与 `submit-preview` 摘要都对应 `export` 生成的紧凑
UTF-8 字节，而不是按空白或转义规范化后的 JSON 摘要：中文和非 BMP 字符按多字节
UTF-8 保存，请求中的 JSON `\uXXXX` 转义会解码成这些字符，导出末尾不添加换行。
即使 PEC 或解码后的公开包相同，CRLF/LF 副本或 ASCII 转义 JSON 的原始摘要也不同。
Windows 编辑器可能加入 CRLF、末尾换行或 UTF-8 BOM：对这些改动字节传入预览摘要会以
`package digest mismatch` 拒绝；CRLF/LF 或转义副本只有传入其实际字节摘要时才被
`submit-preview` 接受，并显示不同的原始摘要和确认值；带 UTF-8 BOM 的文件即使摘要
匹配也会以 `expected UTF-8 JSON` 拒绝。请将导出原件保存为无 BOM、无额外换行符的
UTF-8。

The short example is for Linux Bash using the workflow helpers above; do not
use encoding-changing Windows PowerShell or cmd.exe text redirection. Set
`EXPECTED_SHA` from an `export-preview.sha256` you reviewed first; the example
computes the saved file's digest only to check equality, then passes that
expected digest to the original confirmation step. `submit-preview` checks the
actual saved file bytes, so only an unchanged export matches the export digest.
下方短例仅适用于使用上述辅助函数的 Linux Bash；不要使用会改变编码的 Windows
PowerShell 或 cmd.exe 文本重定向。请先将已核对的 `export-preview.sha256` 填入
`EXPECTED_SHA`；示例只计算保存文件的摘要以核验相等，随后将预期摘要交给原确认步骤。
`submit-preview` 按实际保存的文件字节校验，因此只有保持原样的导出文件与导出摘要一致。

```bash
# Linux Bash using the workflow helpers above. request.json holds
# {"package": ..., "local": {}}; export writes compact UTF-8 bytes without
# BOM or trailing newline. Do not use Windows PowerShell/cmd.exe text
# redirection; on Windows write bytes in binary mode.
# Copy EXPECTED_SHA from the export-preview.sha256 you reviewed; never fill
# it with the freshly computed saved-file digest.
EXPECTED_SHA='paste-reviewed-export-preview-sha256'
(
  set -euC   # exit on failure, unset variables, and noclobber redirection
  # Explicit exits keep failures local even without caller errexit.
  tmpdir=$(mktemp -d "${WORK:?set WORK first}/export.XXXXXXXX") || exit 1
  [ -n "$tmpdir" ] && [ -d "$tmpdir" ] || exit 1
  OUT="$tmpdir/package.json"
  [ ! -e "$OUT" ] || exit 1   # fresh dir + noclobber: refuse overwrite
  author export < request.json > "$OUT" || exit 1
  actual=$(sha256sum < "$OUT") || exit 1
  actual=${actual%% *}
  [ -n "$actual" ] || exit 1
  [ "${#EXPECTED_SHA}" -eq 64 ] || exit 1
  [ "$actual" = "$EXPECTED_SHA" ] || {
    printf '%s\n' 'saved export digest does not match reviewed export-preview.sha256; stop' >&2
    exit 1
  }
  # Keep these exact bytes: no BOM, no CRLF conversion, no added trailing newline.
  # submit-preview checks the actual saved file bytes; only this unchanged
  # export matches export-preview.sha256. Review the preview, then paste its
  # confirmation through submit_package; never skip preview/digest confirmation.
  submit_package alice "$EXPECTED_SHA" "$OUT"
)
```

Give Bob the exact `share` returned by submission. Bob opens the same catalog.
Check the fetched copy against Alice's digest. For each import below, review
the source, version, digest, parameters, profile and file. Only if you agree,
paste the full `confirmation` value without quotes at the prompt. Enter a
blank line to cancel and stop. Repeat the preview after any change.
将投稿返回的完整 `share` 交给 Bob，在同一目录获取并对照 Alice 的摘要。每次导入前
核对来源、版本、摘要、参数、配置及文件。仅在同意时按提示粘贴本次预览的完整
`confirmation` 值，不含引号。直接回车取消并停止后续步骤。输入有变化须重新预览。

```sh
V1=alice/firefly-demo@1.0.0
V2=alice/firefly-demo@2.0.0
market fetch "$V1" > "$BOB/offline copy.json"
printf '%s  %s\n' "$H1" "$BOB/offline copy.json" | sha256sum -c -
review_import() (
  market preview "$BOB" "$FILE" "$1" || return 1
  printf '%s' 'Paste confirmation or press Enter to cancel / 粘贴确认值或回车取消 > '
  IFS= read -r reply && test -n "$reply" &&
    market import "$BOB" "$FILE" "$1" --confirm "$reply"
)
review_import "$V1" && binding check "$BOB" "$H1" "$FILE"
```

**Update / 更新** — Compare the current v1 digest with the pinned v2 share.
The comparison cannot authorize import. Check v2 before retiring v1.
用当前 v1 摘要与指定的 v2 分享标识比较。比较不产生授权。先确认 v2 引用有效，再决定是否解绑 v1。

```sh
submit_package alice "$H2" "$ALICE/2.0.0.json"
market compare "$BOB" "$FILE" "$H1" "$V2"
review_import "$V2" && binding check "$BOB" "$H2" "$FILE"
```

**Check before unbinding / 解绑前只读检查** — Before each `binding revoke ...
--confirm` below, inspect only the exact target package about to be removed. The
two removals below use different package digests: `$H1` for the first v1 removal
and `$H2` for the later v2 removal; never use `$H1` to preview the `$H2` removal
(or vice versa). For `binding revoke-preview PROFILE SHA256`, `PROFILE` must be
the existing private profile directory you originally chose for import (here
`$BOB`), not the author parameter object also called `profile`; the directory
path reported as `profile` by `market preview` JSON (top-level `profile`) or
`browse --json` (inside `preview.profile`) is that resolved directory path, not
a profile ID or name. Pass the reviewed lowercase package SHA-256
(`package.sha256`; `$H1` for v1, `$H2` for v2), never the selected file digest
(`local.sha256` or text `file sha256`), the share, or a guessed catalog/offline
source. `market preview` JSON shows `profile`, `package.sha256` and
`local.sha256` for both catalog and offline input; `browse` JSON/text shows the
same package SHA-256 and `profile` for its catalog selection route (text also
labels `file sha256`); `market import` and `binding check` report the package
digest for the chosen profile/input but print no profile path. Offline input
uses the same originally chosen profile and the digest supplied with `-` (here
`$H1`).

```sh
# Use only the line matching the exact target about to be removed; both are
# read-only previews. First v1 removal below uses $H1; later v2 removal uses $H2.
# 只选与即将移除目标一致的对应行；两行都是只读预览。下方先移除 v1 用 $H1，后续移除 v2 用 $H2。
binding revoke-preview "$BOB" "$H1"   # before removing v1 / 移除 v1 前
binding revoke-preview "$BOB" "$H2"   # before removing v2 / 移除 v2 前
# Returns bound, sha256, writes_nothing:true and fixed impact only; no
# path/source/token/write and no unbind. Only the separate explicitly confirmed
# `binding revoke ... --confirm` below clears a reference.
# 仅返回 bound、sha256、writes_nothing:true 与固定 impact；不含路径/来源/
# token，不写盘、不解绑；只有下方另行显式确认的 `binding revoke ... --confirm`
# 才清除引用。
```

`binding revoke-preview` is completely read-only and never clears or changes any
reference or file. Only the separate explicitly confirmed `binding revoke ...
--confirm` clears one profile's active local reference for that package, keeping
the stored public package, offline copy, selected file and other
bindings/profiles. Unbinding is not start authorization and not an uninstall;
starting needs separate host authorization, and this folder has no uninstall
CLI.

解绑前在下方每个 `binding revoke ... --confirm` 前只检查即将移除的确切目标包。下方
两次撤销使用不同包摘要：首次移除 v1 用 `$H1`，后续移除 v2 用 `$H2`；不要用 `$H1`
预览 `$H2` 的撤销（反之亦然）。对于 `binding revoke-preview PROFILE SHA256`，
`PROFILE` 必须是导入时自己原选的现有私有配置目录（本处 `$BOB`），不是作者参数对象
`profile`；`market preview` JSON 顶层 `profile` 或 `browse --json` 的
`preview.profile` 报告的是该解析后的目录路径，不是 profile 标识/名称。传入已核对的
小写包 SHA-256（`package.sha256`；v1 用 `$H1`，v2 用 `$H2`），不要传所选文件摘要
（`local.sha256` 或文本 `file sha256`）、分享标识或猜出的目录/离线来源。
`market preview` JSON 对目录与离线输入都会显示 `profile`、`package.sha256` 与
`local.sha256`；`browse` JSON/文本在目录选择路径显示相同包 SHA-256 与 `profile`
（文本另标 `file sha256`）；`market import` 与 `binding check` 只报告所传 profile/
输入的包摘要，不打印 profile 路径。离线导入沿用同一原选 profile 和随 `-` 提供的
摘要（本工作流为 `$H1`）。

`binding revoke-preview` 完全只读，绝不清除或改动任何引用或文件；只有另行显式确认的
`binding revoke ... --confirm` 才清除一个 profile 中该包的当前活动本地引用，并保留
已存公开包、离线副本、所选文件及其他绑定/其他 profile。解绑不是启动授权，也不是
卸载：启动需要独立宿主授权，本目录工具没有卸载 CLI。

Only if v2 is bound and you agree to remove Bob's v1 reference, run this
separate step. For the rollback example, complete this step first.
仅在 v2 绑定成功且同意移除 Bob 的 v1 引用时执行。下方回滚示例以此步已完成为前提。

```sh
binding revoke "$BOB" "$H1" --confirm
```

**Rollback / 回滚** — Alice can withdraw v2. This blocks new imports from
this catalog and invalidates old previews. Bob's v2 binding survives.
Compare from v2 back to active v1, then review and confirm v1 again.
Alice 可撤回 v2，阻止在本目录新导入并使旧预览失效。Bob 已有的 v2 绑定保留。
从 v2 比较到仍可获取的 v1，再次预览并确认 v1。

```sh
market withdraw alice "$V2"
binding check "$BOB" "$H2" "$FILE"
market compare "$BOB" "$FILE" "$H2" "$V1"
review_import "$V1" && binding check "$BOB" "$H1" "$FILE"
```

Only after checking v1, separately consent to removing the v2 reference.
The switch is not atomic. Stopping between steps can leave both references.
Neither revocation nor withdrawal deletes the exported packages, offline copy
or selected file. Reuse the same catalog for withdrawal checks.
确认 v1 绑定有效后，另行同意才解绑 v2。切换分步进行，中途停止可能保留两个引用。
解绑和撤回都不会删除导出包、离线副本或所选文件。检查撤回须使用同一目录。

```sh
binding revoke "$BOB" "$H2" --confirm
```

For offline input, replace the share in both `market preview` and `market import`
with `- "$H1"` and redirect `< "$BOB/offline copy.json"` into each command.
离线入口须在预览和导入两步都用 `- "$H1"` 替换分享标识，并分别重定向同一份离线原件。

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
commit; the interactive browser holds the lock only to list a snapshot and again
to revalidate and preview after the selection, not while waiting for input.
Retry a busy command. Preserve a conflicting or damaged directory for
inspection. The checksum detects accidental damage, not forgery or rollback
by its owner. Actor names simulate users under one OS account. No authentication,
network or cross-catalog withdrawal service is provided. Always reopen the same
directory. The standalone demo below has no access to this history.
交互浏览器仅在列出快照和选择后重新校验、预览时持锁，等待输入时不持锁。
占用时请重试。冲突或损坏时请保留现场。作者名仅模拟身份，校验不能防范目录所有者
伪造或回滚。撤回只对同一目录有效，不会同步至其他目录或下方的独立演示。

Run `python3 -IBS scripts/plugin_market/test_private_catalog.py -v`.
Run the two-profile end-to-end author → share → browse/PEC → confirm import → update/rollback regression with
`python -IBS scripts/plugin_market/test_workflow.py -v`.
用 `python -IBS scripts/plugin_market/test_workflow.py -v` 运行双配置作者投稿/分享、浏览与 PEC、确认导入、更新回滚端到端回归。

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

## Browse a private catalog before import / 导入前浏览私有目录

Browse an existing private catalog directory, choose an active package, show its
source, version, permissions and a read-only pre-import preview without writing
a binding. The browser reuses the private catalog lock/restore and the preview
confirmation from `link.py`; it never downloads, installs, trusts, changes
permissions, or runs an engine.
打开已有的私有目录，选择可用包，显示来源、版本、权限及只读的导入前预览；不会写入绑定，
也不会下载、安装、写入信任、修改权限或运行引擎。

```sh
python -IBS scripts/plugin_market/browse.py "$DIR" "$PROFILE" "$FILE" '{"build":"/demo/build","model":"/demo/model.gguf","format":"gguf","port":9300,"context":2048,"gpu_layers":0}'
```

Use `--query QUERY` (or `--query=QUERY`) to filter the initial list with the
existing catalog search: a case-insensitive substring over the share key
(`author/id@version`) and public name (v1 packages have no separate description
field). Numbers refer only to the filtered snapshot and remain bound to those
entries during the lock/revalidation step; an empty filter result cancels safely,
and withdrawal, cancel and `--pec` behavior are unchanged.
用 `--query QUERY`（或 `--query=QUERY`）复用现有目录搜索按分享键
（`author/id@version`）与公开名称做不区分大小写子串筛选（v1 包没有独立描述字段）；
编号只对应筛选后的原快照，在重取锁复核时仍绑定原条目；无匹配可安全取消，撤回、取消与
`--pec` 纯输出行为不变。

### Filter declared formats, page the filtered snapshot and combine preview options / 按声明格式筛选、分页已筛选快照与组合预览选项

Add `--format FORMAT` (or `--format=FORMAT`; once) to keep only packages whose
validated public PEC `formats` declaration contains that format, compared
case-insensitively after the optional `--query` filter on the same restored
snapshot inside the initial catalog lock. This matches the public declaration
only: it never runs an engine, probes actual format support, installs, or
changes `verified`. An unlisted or empty declaration remains unknown rather than
rejected: without `--format`, such a package still previews with `declared: no`,
`support: unknown` and `trust: external`; a format with no declared matches
leaves an empty list that cancels safely.
用 `--format FORMAT`（或 `--format=FORMAT`，仅一次）在可选 `--query` 筛选之后，
于初始目录锁内对同一恢复快照按已校验公开 PEC `formats` 声明做忽略大小写的精确筛选。
它只匹配公开声明，不运行引擎、不探测实际格式支持、不安装、不改变 `verified`；
未列出或声明为空的包仍为未知而非拒绝：不加 `--format` 时仍可预览并显示
`declared: no`、`support: unknown`、`trust: external`；无声明匹配时得到空列表并可安全取消。

Add optional `--page N` and `--page-size N` (space or `=` forms, once each,
positive integers) to slice the already query/format-filtered snapshot. `--page`
defaults to 1 and requires `--page-size`; when `--page-size` is omitted, the
default list, numbering and output are unchanged. With N matched entries, the
page count is `ceil(N / size)` (an empty result still shows
`page: 1/1 (no packages)`); the valid range is `1..pages`, and an out-of-range
page exits 1 with `unavailable:` and no stdout before listing. The menu reports
`page: p/pages (packages start-end of total)` (prompts/filter/page lines go to
stderr for `--json` and `--pec`). Displayed entries keep their global numbers in
the filtered snapshot, not 1..size: with six matches, page 2 of size 2 shows
numbers 3 and 4. A number or exact share is accepted only while displayed on
the current page; a number from another page or a share not on the current page
is rejected with exit 1 and empty stdout, never resolved by hidden lookup or
silent package swap. After selection the browser reacquires the catalog lock
and revalidates the originally listed entry and its withdrawal status: if
another command withdraws or changes it while the browser waits (the lock is
released during input), rerun the browser to refresh the list and choose again;
selecting the stale number fails with `selection was withdrawn since it was
listed; refresh and choose again` and writes nothing. A blank line, `q` or
`cancel` cancels without revalidation or writes.
可再加可选 `--page N` 与 `--page-size N`（空格或 `=` 形式，各仅一次，正整数），
对已完成 query/format 筛选的同一快照切片。`--page` 默认为 1 且必须配
`--page-size`；省略 `--page-size` 时保持原列表、编号和输出不变。有 N 条匹配时
页数为 `ceil(N / size)`（空结果仍显示 `page: 1/1 (no packages)`），合法页码为
`1..pages`，越界页码在列出前以 `unavailable:` 和空 stdout 退出 1。菜单显示
`page: p/pages (packages start-end of total)`（`--json`/`--pec` 的提示、筛选、页码行
写入 stderr）。页内条目保留其在筛选快照中的全局编号，不是每页从 1 重新编号：
例如 6 条匹配、页大小 2 的第 2 页显示 3、4。只有当前页展示的编号或完整分享标识才可选中；
跨页编号或不在当前页的分享会以退出 1、空 stdout 拒绝，绝不静默查找或换包。
选择后浏览器重新取锁复核原列出条目及撤回状态：等待输入期间锁已释放，若另一命令
撤回或修改了该条目，须重跑浏览器刷新列表后重选；输入旧编号会以
`selection was withdrawn since it was listed; refresh and choose again` 失败且
不写任何文件。空行、`q` 或 `cancel` 取消时不复查也不写入。

`--pec` and `--compare-old` compose with the same filtered and paged snapshot.
`--pec` with `--query`/`--format`/`--page` still emits only the selected
validated six-field public PEC bytes on stdout, with no trailing newline, menu,
filter/page line, path, profile, binding or confirmation token; filter/page
prompts stay on stderr, cancellation writes zero stdout bytes and exits 0, and
withdrawn/changed/invalid choices exit 1 with zero stdout. `--compare-old
OLD_SHARE` (alias `--compare`) works with `--query`/`--format`/`--page` and
compares the active selected page entry with the explicit old share from the
same catalog after revalidation; the read-only result shows old/new source,
version, withdrawn status and declaration changes without local paths, binding
writes, authorization, installation, rollback or confirmation token (old
withdrawn shares remain inspectable for comparison). `--pec` conflicts with
`--json` and `--compare-old`; duplicate/missing options, unknown old shares and
stale/withdrawn selections are rejected explicitly.
`--pec` 与 `--compare-old` 同样可组合到上述筛选及分页快照。带
`--query`/`--format`/`--page` 的 `--pec` 仍只在标准输出给出选中且已校验的公开 PEC
六字段字节，无尾换行、菜单、筛选/页码行、路径、配置、绑定或确认 token，筛选/页码
提示留在标准错误；取消时标准输出为空且退出 0，撤回/变化/非法选择则退出 1 且标准输出
为空。`--compare-old OLD_SHARE`（别名 `--compare`）可与
`--query`/`--format`/`--page` 同用，在复核后将当前选中的活动页条目与同一目录显式
旧分享比较；只读结果展示旧/新来源、版本、撤回状态与声明变化，不显示本机路径、
不写绑定/授权、不安装、不回滚、不给确认 token（已撤回旧版仍可只读比较）。`--pec`
不能与 `--json` 或 `--compare-old` 同用；重复/缺失选项、未知旧分享及失效/撤回选择
均显式拒绝。

With both Firefly versions active in the `$DIR` catalog from the workflow above
(both declare `gguf` and `strata_pack`; run before the rollback withdrawal),
this replayable example combines query, declared-format filter and page 2 of
size 1, showing the global number 2 and selecting only that displayed entry:
沿用上方工作流 `$DIR` 中两个可用 Firefly 版本（两者均声明 `gguf` 和
`strata_pack`，在回滚撤回 v2 之前），下面的可重放示例组合 query、声明格式筛选与
页大小 1 的第 2 页，显示全局编号 2 且只选中该当前页条目：

```sh
printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" "$BOB" "$FILE" \
  '{"build":"/demo/build","model":"/demo/model.gguf","format":"gguf","port":9300,"context":2048,"gpu_layers":0}' \
  --json --query firefly --format gguf --page-size 1 --page 2
# Menu on stderr includes:
#   filter: 'firefly'
#   filter: declared format 'gguf' (declaration only; unlisted remains unknown, not rejected)
#   page: 2/2 (packages 2-2 of 2)
#   2. alice/firefly-demo@2.0.0 - Firefly Demo (source: catalog)
# Entering 1 on this page fails with exit 1, no stdout and
# "unavailable: package number is not in the available list"; entering
# alice/firefly-demo@1.0.0 fails with "unavailable: package is unknown or unavailable in this catalog".
```

For the same filtered page, pure PEC and read-only comparison need only the
catalog directory:
同一筛选页的纯 PEC 与只读比较只需目录：

```sh
printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" \
  --pec --query firefly --format gguf --page-size 1 --page 2
printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" \
  --json --query firefly --format gguf --page-size 1 --page 2 \
  --compare-old alice/firefly-demo@1.0.0
```

The first command prints only the selected v2 public PEC JSON (no trailing
newline); the second prints the read-only `compared` JSON result and never
writes a binding, confirmation token or preview path. Selecting an out-of-range
page (for example `--page 3`) exits 1 with no stdout; `--page` without
`--page-size`, duplicate options, and `--pec` with `--compare-old` also exit 1
with no stdout and `unavailable:`. `--format` matches declarations only: without
the filter, a preview using an unlisted profile format (for example `basalt_pack`
for Firefly) still works and reports `declared: no`, `support: unknown`,
`trust: external`.
第一条命令只输出选中的 v2 公开 PEC JSON（无尾换行）；第二条输出只读 `compared`
JSON 结果，不写绑定、确认 token 或预览路径。越界页码（如 `--page 3`）以退出 1
且空标准输出拒绝；仅给 `--page` 缺少 `--page-size`、重复选项以及 `--pec` 与
`--compare-old` 同用也以退出 1、空标准输出和 `unavailable:` 拒绝。`--format`
只匹配声明：不加该筛选时，使用未列出的 profile 格式（例如 Firefly 的
`basalt_pack`）仍可预览，并报告 `declared: no`、`support: unknown`、
`trust: external`。

### List active same-plugin versions before comparing / 比较前列出同插件活动版本

Use `--versions` for an optional read-only list of active versions that share
the selected entry's exact `author` and plugin `id`; `browse.py DIR --versions
[--json]` needs only the catalog, and the full existing form validates local
inputs internally without printing them. Combine it with
`--query`/`--format`/`--page`/`--page-size` to choose the current entry from a
filtered/paged menu: selection still accepts only the current page's displayed
number or exact share and is revalidated against the originally listed entry.
After revalidation, the versions list is taken from all active entries with the
same exact `author` and `id` in the current locked catalog snapshot, preserving
catalog order. It is intentionally not limited by the initial query/format
filter or page/page-size slice; those options only choose the current entry.
Same-name packages from another author, same-author packages with another id,
and withdrawn versions are excluded. The list does not auto-select any version,
sort by version number, label old/new, run `--compare-old`, or write anything;
copy an exact listed share into `--compare-old` only when you choose to compare.
用 `--versions` 可选地只读列出与当前条目精确同 `author` 同插件 `id` 的活动版本；
`browse.py DIR --versions [--json]` 只需目录，既有完整参数形式仅内部校验本地输入且不输出。
可与 `--query`/`--format`/`--page`/`--page-size` 组合以从筛选/分页菜单选择当前条目：
选择仍只接受当前页展示编号或精确分享，并按原列出条目重取锁复核。复核后的版本列表取自
当前锁定目录快照中全部精确同 `author` 同 `id` 的活动条目，保持目录顺序；它刻意不受
初始 query/format 筛选或 page/page-size 分页限制，这些选项只用于选择当前条目。公开名
相同的其他作者、同作者其他 id 以及已撤回版本都不会混入。列表不会自动选中任何版本、
不按版本号排序、不标旧/新、不执行 `--compare-old`、不写任何文件；仅在选择比较时把清单中
的精确分享标识复制给 `--compare-old`。

The menu printed before input may reflect entries active at listing time. If
another active candidate is withdrawn while the browser waits, the
post-selection locked snapshot excludes it from the versions result (no stale
withdrawn share is listed there). If the selected entry itself is withdrawn or
changed while waiting, the browser rejects with the existing refresh message,
exit 1 and empty stdout; rerun the browser to refresh the list and choose again.
A blank line, `q` or `cancel` cancels without revalidation or writes.
`--versions --json` returns `status:"versions"`, the selected `selection`, the
ordered `versions` public entries (each with `share`, `version`, `source`,
`author`, `id`, `name`, `sha256`, `digest_checked`, `verified` and
`withdrawn:false`) and `binding_written:false`; menu/filter/page prompts stay on
stderr. Plain text prints the selected entry and one `version X: share` line per
active version with a listing-only notice. `--versions` conflicts with `--pec`
and `--compare-old` (exit 1, empty stdout, `unavailable:` message), while
`--json` is supported and cancel keeps the existing cancelled behavior. Existing
default output, `--pec` pure output and `--compare-old` read-only output are
unchanged.
输入前菜单可能显示列出时仍活动的条目；等待期间若其他候选被撤回，选择后的锁定快照会把
它排除在版本结果之外（清单不输出已撤回旧分享）。若选定条目自身在等待期间被撤回或修改，
沿用既有刷新提示以退出 1、空 stdout 拒绝；重跑浏览器刷新列表后重选。空行、`q` 或
`cancel` 取消时不复查也不写入。`--versions --json` 返回 `status:"versions"`、当前
`selection`、按目录顺序的公开 `versions` 条目（含 `share`、`version`、`source`、
`author`、`id`、`name`、`sha256`、`digest_checked`、`verified`、`withdrawn:false`）
及 `binding_written:false`；菜单/筛选/页码提示留在 stderr。普通文本输出当前条目及每个
活动版本的 `version X: share` 行与会仅列出、不自动比较的说明。`--versions` 与 `--pec`
或 `--compare-old` 互斥（退出 1、空 stdout、`unavailable:` 提示），支持 `--json`，
取消沿用既有行为。默认输出、`--pec` 纯输出与 `--compare-old` 只读输出保持不变。

The `author` value is a simulated catalog actor/label, not authentication: an
exact `author/id@version` share or listing entry never proves who published a
package, verifies its engine, authorizes execution/installation, or changes
`verified` (which remains false); compare results likewise do not authenticate
the author. Use `--versions` only to obtain explicit active shares for
`--compare-old`, not as trust or identity verification.
`author` 只是模拟目录中的操作者标签，不构成认证：精确 `author/id@version` 分享或列表条目
不能证明发布者身份、验证引擎、授权执行/安装或改变 `verified`（仍为 false）；比较结果
同样不认证作者。`--versions` 仅用于取得供 `--compare-old` 使用的显式活动分享，不是信任
或身份认证。

Using the two active Firefly versions from the workflow above (before withdrawing
v2), this replayable example selects v2 through a filtered page while the
versions list still includes both active same-plugin versions in catalog order:
沿用上方工作流中两个活动的 Firefly 版本（撤回 v2 之前），下面的可重放示例通过筛选页
选中 v2，同时版本列表仍按目录顺序列出两个活动同插件版本：

```sh
printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" \
  --versions --json --query firefly --page-size 1 --page 2
# stderr page: 2/2 (packages 2-2 of 2)
# stdout JSON: status "versions"; selection alice/firefly-demo@2.0.0;
# versions in catalog order include alice/firefly-demo@1.0.0 (1.0.0)
# and alice/firefly-demo@2.0.0 (2.0.0); binding_written false.

printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" \
  --json --query firefly --page-size 1 --page 2 \
  --compare-old alice/firefly-demo@1.0.0
```

The first command lists the exact share to use for `--compare-old`; the second
performs the explicit read-only comparison after revalidation and returns no
confirmation token or local path. `--versions` itself never selects an old
version or issues a comparison. `--versions` with `--pec` or `--compare-old`
conflicts; `--versions` with an out-of-range page follows the existing page
error behavior.
第一条命令列出可供 `--compare-old` 使用的精确分享标识；第二条在复核后执行显式只读
比较，不返回确认 token 或本机路径。`--versions` 本身不会选择旧版本或发起比较；
`--versions` 与 `--pec` 或 `--compare-old` 互斥；带越界页面的 `--versions`
沿用既有页码错误行为。

### Compare the selected version with an old share / 与显式旧版分享比较

Use `--compare-old OLD_SHARE` (alias `--compare OLD_SHARE`) with an explicit old
share from the same catalog after selecting the new version; `browse.py DIR
--compare-old OLD_SHARE [--json]` needs no profile/file, and the full existing
form validates local inputs internally without printing them. The read-only
result reuses the existing compare classification and same-snapshot lock
revalidation, and shows old/new source, version, withdrawn status and public PEC
declaration changes (`schema/contract/engine_id/executable/args/formats`); it
never prints private preview parameters, local paths, or a confirmation token,
and writes no binding, authorization, installation, rollback or automatic
change. Unknown old shares and option conflicts are rejected explicitly; old
withdrawn/cross-package/invalid cases follow existing compare policy and never
silently swap packages. Default output and `--pec` pure output are unchanged;
`--pec` with `--compare-old` is a conflict.
用 `--compare-old OLD_SHARE`（别名 `--compare OLD_SHARE`）在选定新版本后与同一目录中
显式旧版比较；`browse.py DIR --compare-old OLD_SHARE [--json]` 不需要配置/文件，完整原有
形式仅在内部校验本地输入且不输出。只读结果复用既有比较分类与同快照重取锁复核，展示旧/新
来源、版本、撤回状态与公开 PEC 声明变化（`schema/contract/engine_id/executable/args/formats`），
不展示私有预览参数、本机路径或确认票，不写绑定/授权、不安装、不回滚、不自动变更；未知旧版
与选项冲突显式拒绝，旧版撤回/跨包/失效按原比较策略且绝不静默换包。默认与 `--pec` 纯输出不变，
`--pec` 与 `--compare-old` 冲突。

Use `--format-diff` only with `--compare-old OLD_SHARE` to show an independent
old-to-new difference of the declared preview formats after the same selection
revalidation: `old` is always the explicit `--compare-old` share and `new` is the
selected entry, even when the old share has a higher version label; no version
sorting, automatic upgrade or ordering is applied. `added`/`removed` list only
format declarations present in the new/old declaration and absent from the
old/new one, in original declaration order. An empty declaration is reported as
unknown (`old_unknown`/`new_unknown`), not as unsupported, and declarations do
not prove runtime support. Without `--format-diff`, existing compare text and
JSON are unchanged; with it, JSON adds an independent `format_diff` key and text
adds a separate `Format declarations (old -> new; declaration only, not
runtime-tested):` section. `--format-diff` without `--compare-old` exits 1 with
empty stdout; cancellation keeps the existing cancelled result and writes
nothing.
仅在配合 `--compare-old OLD_SHARE` 时可用 `--format-diff`，在相同选择复核后独立展示
声明预览格式从旧到新的差异：`old` 始终是显式 `--compare-old` 指定分享，`new` 始终是
当前选定条目，即使用户给出的旧分享版本号更高或顺序反向，也不会按版本号排序、自动升级
或交换新旧；`added`/`removed` 仅列出新/旧声明中新增/移除的格式声明，保留声明原顺序。
空声明标为未知（`old_unknown`/`new_unknown`），不视作不支持；声明本身不证明运行支持。
不带 `--format-diff` 时既有比较文本与 JSON 完全不变；带上时 JSON 仅新增独立
`format_diff` 键，文本追加独立
`Format declarations (old -> new; declaration only, not runtime-tested):` 小节。
在无 `--compare-old` 时使用 `--format-diff` 会以退出 1、空 stdout 拒绝；取消沿用既有
cancelled 结果且不写入任何文件。

For example, with active `alice/firefly-demo@1.0.0` declaring `gguf` and
`strata_pack` and `alice/firefly-demo@2.0.0` declaring only `gguf` (the same
synthetic browser regression data), compare old v1 with selected v2:
例如目录中活动的 `alice/firefly-demo@1.0.0` 声明 `gguf` 与 `strata_pack`，
`alice/firefly-demo@2.0.0` 仅声明 `gguf`（与浏览器合成回归数据相同），比较旧 v1
与选中的 v2：

```sh
printf '%s\n' '2' |
  python3 -IBS scripts/plugin_market/browse.py "$DIR" \
  --json --compare-old alice/firefly-demo@1.0.0 --format-diff
# stdout adds format_diff: direction "old->new",
# old_share alice/firefly-demo@1.0.0, new_share alice/firefly-demo@2.0.0,
# old_formats ["gguf","strata_pack"], new_formats ["gguf"],
# added [], removed ["strata_pack"], changed true,
# old_unknown false, new_unknown false,
# declaration_only true, runtime_tested false, unlisted_unknown true.
```

Reversing the explicit shares (`--compare-old alice/firefly-demo@2.0.0`, select `1`)
still shows `old->new` as 2.0.0 -> 1.0.0 with `added: ["strata_pack"]`,
`removed: []`; omitting `--format-diff` keeps the existing output.
反向显式分享（`--compare-old alice/firefly-demo@2.0.0` 并选择 `1`）仍按
2.0.0 -> 1.0.0 的 `old->new` 显示并给出 `added: ["strata_pack"]`、`removed: []`；
省略 `--format-diff` 则保持既有输出。

Enter a listed number or exact share. A blank line, `q` or `cancel` stops
without showing a preview or writing anything. `--json` emits the structured
result on stdout and keeps the menu and prompt on stderr. The permissions block
reports the effective authorization boundary because v1 packages declare no OS
permission scopes: trust is external, verified is false, execution/installation/
network/trust/permission writes are not granted, and a later import still needs
its own explicit confirmation. Unavailable catalogs, withdrawn/unknown choices,
missing profiles or files exit 1 with `unavailable:` and leave inputs untouched.
输入列表编号或完整分享标识；空行、`q` 或 `cancel` 会取消且不显示预览、不写任何文件。
`--json` 在标准输出给出结构化结果，菜单和提示留在标准错误。v1 包没有系统权限字段，
权限块显示实际授权边界：trust 为 external、verified 为 false，不授予执行、安装、联网、
信任写入或权限修改，之后导入仍需单独明确确认。目录不可用、目标已撤回或未知、配置或
文件缺失时以 1 退出并输出 `unavailable:`，保持输入不变。配置目录和所选文件须位于目录外；
预览会显示所选本地路径，请保持输出私密。复用目录锁和恢复只读取目录并持有锁，可能更新访问时间，
但不改目录内容、权限位、修改时间、配置目录或绑定存储。

The browser releases the catalog lock while waiting for input, so another
command can add or withdraw entries without waiting for the menu. After a choice
it reacquires the lock and rechecks the catalog identity, the originally listed
entry (including source, name, version and digest) and its withdrawal status.
A number stays bound to the entry shown at listing time; a withdrawn, changed or
unavailable selection is rejected with an `unavailable:` message asking to
refresh and choose again, never silently switching to a same-name entry. A
corrupted snapshot is rejected by the normal catalog validation before
revalidation; a validly rewritten same-share entry with changed name, digest or
key fields is rejected by the revalidation with that refresh message. A
cancelled choice does not revalidate or write anything.
浏览器等待输入时释放目录锁，其他命令可新增或撤回条目；选择后会重新取锁核对目录标识、
原先列出条目（含来源、名称、版本、摘要）及撤回状态。编号始终绑定列出时的条目；已撤回、
已变化或不可用的选择会以 `unavailable:` 拒绝并提示刷新重选，绝不静默换成同名条目；
损坏的快照先由正常目录校验拒绝，合法重写同 share 但改动名称、摘要或关键字段时由条目复核
以同一刷新提示拒绝；取消不回查也不写入任何文件。

### Emit only a public PEC template / 只输出可公开 PEC 模板

Use `--pec` to emit only the selected package's validated public PEC description
(`schema`, `contract`, `engine_id`, `executable`, `args`, `formats` with the
original `{model}`/`{port}` placeholders) as one compact UTF-8 JSON value on
stdout, with no trailing newline, menu, path, profile, binding, confirmation
token, resolved local parameter, or extra hint. Prompts/menu stay on stderr.
`browse.py DIR --pec` needs only the catalog and an explicit selection; the
existing full form `browse.py DIR PROFILE FILE [PARAMS_JSON] --pec` also
validates those local inputs through the preview path without printing them.
Cancellation prints no stdout bytes and exits 0; withdrawn, changed, invalid,
non-exportable, or malformed inputs print no stdout bytes and exit 1. The
selected raw package is validated and converted by the existing author `pec`
format, so the result matches the desktop custom-engine description input
(closed six-field object, at most 16 KiB, UTF-8). Default output and `--json` are
unchanged; `--pec` cannot be combined with `--json`; no file, binding, import or
authorization is written.
`--pec` 仅在用户明确选择后把已校验的公开 PEC 模板（保留 `{model}`、`{port}` 等占位符）
以紧凑 UTF-8 JSON 写到标准输出，不带结尾换行、菜单、路径、配置、绑定、确认 token、
已解析本机参数或额外提示；菜单/提示留在标准错误。只给目录与 `--pec` 即可，也兼容原有
完整参数形式并在内部校验本地输入但不输出。取消时标准输出为空且退出 0；撤回、变化、非法、
不可导出或畸形输入时标准输出为空且退出 1。默认输出与 `--json` 不变，且不可与 `--pec` 同用；
不落盘、不导入、不写授权。

Keep the chosen profile and file outside the catalog directory; the preview shows
the chosen local paths, so keep its output private. Reusing the catalog lock and
restore only takes the lock and reads catalog data: it may advance access times,
but does not change catalog contents, modes, mtimes, profile or binding storage.

Run the browser tests / 运行浏览测试 `python -IBS scripts/plugin_market/test_browse.py -v`.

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

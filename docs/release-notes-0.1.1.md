# Plinth 0.1.1 发布说明 / Release notes

[中文](#中文) · [English](#english)

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.1`
- 安装包：`Plinth_0.1.1_x64-setup.exe`（Windows x64，每用户安装，不需要管理员权限），**16,615,054 字节**
- SHA-256：`11774356ee5a98eddef54e7c1451115a330889f68cba9560bdd32b8eb16b1736`
- 安装包尚未购买 Windows 代码签名，SmartScreen 会提示；请先核对上面的 SHA-256。

### 用户可感知的变更

**跨盘导入可以用了**：模型放在别的盘（例如库在 `D:`、文件在 `X:`）时，导入不再卡在「正在创建硬链接」；文件原地引用，界面会说明。`plinth.exe` 与 `/plinth/v1/models` 也认得这种模型。

**视觉（读图）**：
- Strata GGUF 路线与 PolyStrata 能把图片交给引擎；读图程序在 CPU 上跑，不占显存。
- Strata 原生包（Compact / Balanced / Ultra）在 NVIDIA 上可以看图，判据是引擎与 control 都表示能看图（引擎 `--features` 报 `vision=1`，且 control 会保留 `--vision`），不再按版本号猜；`Qwen4-35B-A3B-Vision.strata` 要放在包旁边。
- Basalt 转换原生包时可以把视觉塔一起打进去（`--mmproj`，包大约多 0.9 GB），运行时用 `"vision": "dynamic"`。
- llama.cpp 新增「视觉投影仪留在内存」（`--no-mmproj-offload`）三态选择。

**MTP 补丁按内容认档**：11 个档位不再只按文件名与大小判断；补齐 9 个 UD 档「分片 2」的大小与 SHA-256；MTP 升级也能找到跨盘导入的模型。

**引擎与界面**：Strata control 0.1.77 + 引擎 0.1.77（AMD 仍 0.1.76）；模型卡片提示 Basalt 原生包；锁目录不再无限增长；对话框在任何显示缩放下完整可见；通知发送者显示 Plinth 而不是 Windows PowerShell。

### 升级与重转

- 已有的 Basalt 原生包要重转一次才能带上视觉塔（约 1 小时）；不看图的用户不受影响。
- Strata GGUF 的运行配置现在带 `vision` 段；没有投影仪时与以前一致。
- `plinth run --dry-run` 现在也会建一个 components 目录（只放 `engine-component.json` 硬链接，不含 exe）。
- 锁目录里旧的空锁文件会在首次加锁时被清理（只清无人持有的）。
- 0.1.0 → 0.1.1 走自带更新器（静默安装 + 独立签名校验）。

### 已验证

单台 RTX 5070 Ti 16 GB + 32 GB 内存、Windows 11 x64 上真跑：安装包 GUI 安装（5 页）、卸载项显示 `Plinth / SC117 / 0.1.1`、首启引导、硬链接导入、准备与启动、应用内对话与 `127.0.0.1:17870`、静默更新、卸载与重装（74/74 项检查）；原生包看图带一张 64×64 纯红图片的请求返回 HTTP 200，回答「The picture is red.」。

### 未验证与已知限制

- AMD（HIP）、Intel Arc、Pascal 只验证过下载、校验、解压，没有在真卡上跑过推理；AMD 上原生包看图按上游实测原因保持关闭。
- 视觉的显存预留只在 5070 Ti 上估过。
- 引擎自己拒绝「Loop 草稿 + 图片」，Plinth 的 plan 还不会提前提示。
- 高 DPI（150%/200%）下窗口仍可能比桌面大（issue #27，计划 0.1.2）。
- 安装器「已安装」页在中文 Windows 上把版本号显示成字面量 `[VERSION]`（issue #36，显示问题）。

### Issues

- 修复：#4、#6、#10（第一项）、#20、#23、#26
- 已知：#27、#36

---

## English

### Download and checksum

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.1`
- Installer: `Plinth_0.1.1_x64-setup.exe` (Windows x64, per-user, no administrator rights), **16,615,054 bytes**
- SHA-256: `11774356ee5a98eddef54e7c1451115a330889f68cba9560bdd32b8eb16b1736`
- The installer is not code-signed; SmartScreen warns on first run. Check the hash above first.

### What changed

**Models on another disk import and run.** A model whose files stay on another volume (library on `D:`, files on `X:`) imports without hanging on "creating the hard link": the files are referenced in place and the screen says so. `plinth.exe` and `/plinth/v1/models` list such models too.

**Pictures.** The Strata GGUF route and PolyStrata can hand pictures to the engine, with the vision program on the CPU rather than the GPU. A Strata native pack (Compact / Balanced / Ultra) reads pictures on NVIDIA when the engine and the control both say they can (the engine reports `vision=1` from `--features` and the control keeps `--vision`), never by version number; `Qwen4-35B-A3B-Vision.strata` has to sit next to the pack. Basalt native conversion can fold the vision tower into the pack (`--mmproj`, about 0.9 GB more) for `"vision": "dynamic"`. llama.cpp gains the three-way "keep the projector on the CPU" choice (`--no-mmproj-offload`).

**MTP tiers are identified by content**, not just file name and size; the second shard of nine UD tiers now has its size and SHA-256 recorded; MTP upgrades find models imported from another disk.

**Engines and interface.** Strata control and engine 0.1.77 (AMD stays 0.1.76); model cards point out the Basalt native pack; the lock folder stops growing; dialogs fit at any display scaling; notifications name Plinth instead of Windows PowerShell.

### Upgrading and re-conversion

- An existing Basalt native pack must be converted once more to carry the vision tower (about an hour); users who do not need pictures are unaffected.
- Strata GGUF run configs now carry a `vision` section; unchanged when there is no projector.
- `plinth run --dry-run` now creates a components folder too (a hard link of `engine-component.json` only, no executable).
- Empty lock files that nobody holds are cleaned on the first lock of each process.
- 0.1.0 → 0.1.1 upgrades through the built-in updater (silent install, separate signature).

### Verified

One RTX 5070 Ti 16 GB / 32 GB RAM, Windows 11 x64: installer GUI (5 pages), uninstall entry showing `Plinth / SC117 / 0.1.1`, first-run tutorial, hard-link import, prepare and start, in-app chat and `127.0.0.1:17870`, silent update, uninstall and reinstall (74/74 checks); a picture request through the native route answered HTTP 200 with "The picture is red.".

### Not verified and known limits

- AMD (HIP), Intel Arc and Pascal: download, checksum and unpack only; no inference was run on those cards. Native-pack pictures stay off on AMD for the upstream reason.
- Vision memory reservations were estimated on one 5070 Ti.
- The engine refuses "Loop draft + pictures" itself; the plan does not warn yet.
- At 150%/200% display scaling the window can still be larger than the desktop (issue #27, planned for 0.1.2).
- The installer's "already installed" page prints a literal `[VERSION]` on Chinese Windows (issue #36, cosmetic).

### Issues

- Fixed: #4, #6, #10 (first item), #20, #23, #26
- Known: #27, #36

# Plinth 0.1.2 发布说明 / Release notes

[English](#english) · [中文](#中文)

---

## English

### Download and checksum

- Repository: `https://github.com/Scorp1o117/plinth`
- Release: `https://github.com/Scorp1o117/plinth/releases/tag/v0.1.2`
- Installer: `Plinth_0.1.2_x64-setup.exe` (Windows x64, per-user, no administrator rights), **16,727,658 bytes**
- SHA-256: `1192c540e381c540b0fecebdbf6e7b8a7ac2cda7a8402f961926850e494212b0`
- The installer is not code-signed; SmartScreen warns on first run. Check the hash above first.

### What changed

**Strata engine packs install again.** Upstream ships the engine archive as a concatenated multi-member gzip (each member unpacks to 4 MiB); the unpacker read only the first member, so the second large DLL failed with `failed to unpack …`. Every member is unpacked now and the space check adds all of them up.

**The installer upgrades in place.** Setup on a machine that already has Plinth updates or repairs it instead of uninstalling first: models and settings stay. When the installed version is newer it makes no change and the silent and passive modes exit with code 1. The Chinese setup page shows real versions instead of a raw `[VERSION]` placeholder, and CI now fails on any untranslated placeholder. The install proofs refuse to run on a machine that has Plinth installed and delete only the credentials they created.

**The window follows the display scaling.** The start size and the minimum size come from the work area, so at 150% and 200% the window opens inside the screen and its minimum still fits; the Continue-download dialog keeps its buttons on screen while its body scrolls.

**A local folder is a model again.** A folder whose name contains a space is recognized (it used to fall through to a Hugging Face text search and end in "not found"), and an imported `.basalt` pack is a model: its card names Basalt, not Strata.

**Smaller things.** The update card says what changed in the new version; the Settings page packs its cards without an empty column; the update smoke test and the CLI hints read a model imported from another volume.

### Verified

On one Windows 11 x64 desktop (RTX 5070 Ti 16 GB, 32 GB RAM), with the exact installer above:

- **Installer.** Fresh install, interactive cancel leaving everything unchanged, in-place update 0.1.1 → 0.1.2 in Chinese keeping models and settings, same-version repair bringing back a deleted `plinth.exe`, and refusal of a newer installation with `/S`, `/P` and `/P /UPDATE` (exit 1, install directory hashes unchanged). Chinese and English page layouts fit.
- **Strata.** The real CUDA 13 engine pack (694,765,674 B, 278 gzip members, 1,162,997,760 B unpacked) installs through the installed candidate; the CUDA 12 pack (2,077,429,760 B unpacked, 496 members) unpacks through the same code. No newer engine build exists, so the engine-update path was not exercised.
- **Window.** At 100% the window proof is 17/17 and the dialog 10/10; at 150% and 200% the dialog is 10/10 and every app-side window check passes (the single 16/17 failure was the proof helper itself, fixed in #52).

### Not verified and known limits

- Windows x64 only. The AMD (HIP), Intel and Pascal (CUDA 12) engine packs are verified for download, checksum and unpack only, not run on the matching cards.
- End-to-end inference is still measured on the one desktop above.
- The refusal of a newer installation lives in the setup itself, so the 0.1.0 and 0.1.1 setups still replace a newer install; 0.1.2 is the first to protect.
- The English installer pages were checked on a compiled variant forced to English, not on an English Windows.

---

## 中文

### 下载与校验

- 仓库：`https://github.com/Scorp1o117/plinth`
- 发布页：`https://github.com/Scorp1o117/plinth/releases/tag/v0.1.2`
- 安装包：`Plinth_0.1.2_x64-setup.exe`（Windows x64，每用户安装，不用管理员权限），**16,727,658 字节**
- SHA-256：`1192c540e381c540b0fecebdbf6e7b8a7ac2cda7a8402f961926850e494212b0`
- 安装包没有代码签名，首次运行会弹 SmartScreen，先核上面的哈希。

### 改了什么

**Strata 引擎包能装了。** 上游把引擎包做成多段 gzip 拼接（每段解开 4 MiB），旧的解包只读第一段，第二个大 DLL 就报 `failed to unpack …`。现在每段都解，需要空间的估算也按所有段相加。

**安装器改成原地更新。** 已经装过 Plinth 的机器再跑 setup 是更新或修复，不再先卸载：模型和设置都留着。装了更新版本时不做任何改动，静默和被动模式退出码 1。中文安装页显示真实版本号，不再把 `[VERSION]` 原样打出来，CI 会拦住没替换的占位符；安装 proof 在已装 Plinth 的机器上拒绝运行，并且只删自己创建的凭据。

**窗口跟着缩放走。** 起始尺寸和最小尺寸按工作区算，150% 和 200% 下窗口开在屏幕内、拖到最小也放得下；「继续下载」的确认框按钮留在屏幕上、正文自己滚。

**本地文件夹又认出来了。** 名字带空格的文件夹不再掉进 Hugging Face 文本搜索报「没找到」；导入的 `.basalt` 包被当成模型，卡片写的是 Basalt 而不是 Strata。

**小的。** 更新卡片会写新版本改了什么；设置页的卡片排满、不留空列；更新冒烟测试和 CLI 提示能读别的盘上导入的模型。

### 已验证

在一台 Windows 11 x64 桌面（RTX 5070 Ti 16 GB、32 GB 内存）上，用上面这个安装包：

- **安装器。** 全新安装、交互式取消（什么都没改）、0.1.1 → 0.1.2 中文原地升级（模型和设置都留）、同版本修复（删掉的 `plinth.exe` 装回来了）、拒绝较新安装（`/S`、`/P`、`/P /UPDATE` 都是退出码 1，安装目录哈希不变）。中英文页面布局都放得下。
- **Strata。** 真的 CUDA 13 引擎包（694,765,674 字节、278 段、解开 1,162,997,760 字节）通过装好的候选版装上；CUDA 12 包（解开 2,077,429,760 字节、496 段）走同一段解包代码。上游还没有更新版本，引擎更新那条路没跑到。
- **窗口。** 100% 下窗口 proof 17/17、对话框 10/10；150% 和 200% 下对话框 10/10，应用侧的窗口检查全过（16/17 里那一条是 proof 脚本自己的问题，#52 已修）。

### 没验证与已知限制

- 只出 Windows x64。AMD（HIP）、Intel、Pascal（CUDA 12）的引擎包只验证了下载、校验、解压，没在对应真卡上实跑。
- 端到端推理仍然只在上面那一台桌面上测过。
- 拒绝较新安装的逻辑在安装器自己身上，所以 0.1.0 和 0.1.1 的安装包仍然会覆盖更新版本；0.1.2 是第一个有保护的。
- 英文安装页是在强制英文的编译变体上验的，不是真的英文 Windows。

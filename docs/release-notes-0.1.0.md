# Plinth 0.1.0 发布说明 / Release notes

[中文](#中文) · [English](#english)

---

## 中文

### 下载与校验

- 仓库地址：`https://github.com/Scorp1o117/plinth`（仓库还没有创建，发布时才会有内容）
- 安装包：`Plinth_0.1.0_x64-setup.exe`（Windows x64，每用户安装，不需要管理员权限）
- SHA-256：`b57768081691a0419dbd8595df877a7f8fdae912f8479969e92d910f85d02fda`
- 校验方法：在 PowerShell 里运行 `Get-FileHash .\Plinth_0.1.0_x64-setup.exe -Algorithm SHA256`，结果应与上面一致
- 项目主页：`https://plinth.sc117.org/`（介绍、下载和更新说明都在这里）

### 这个版本能做什么

- 在 Windows 上用图形界面找模型、检查这台电脑能不能跑、下载、启动，并通过固定的本机地址 `http://127.0.0.1:17870/v1` 给其他应用使用
- 安装包里带有命令行程序 `plinth.exe`，装在应用旁边（默认 `%LOCALAPPDATA%\Plinth`）。设置里的“命令行”卡片显示它的位置，可以复制路径，也可以打开“把 plinth 加入我的 PATH”开关（默认关闭，只改当前用户的 PATH，卸载时会自动移除）。命令行和应用共用同一份设置：不加参数时，命令使用应用的模型库和服务端口，`plinth status` 能看到应用正在运行的服务
- 引擎：llama.cpp，以及 Qwen4-35B-A3B 用的 Strata、PolyStrata 和 Basalt。四个都直接列出、可以直接启动，不需要在设置里打开；专用引擎会按这张显卡下载对应的 Windows 包：CUDA 13、Pascal/Volta（以及驱动低于 580）用的 CUDA 12、AMD Radeon 的 HIP（RDNA 1-4 与 Strix Halo）和 Intel Arc Battlemage G31 的 SYCL。三个专用引擎在 Plinth 里只用 Qwen4-35B-A3B 在一台 NVIDIA 电脑上真跑过，AMD、Intel 和 CUDA 12 的包只做到下载、校验和解压，没有在对应显卡上跑过，界面会照实说明；其他模型会先给出警告，由引擎决定能不能跑。RTX 50 上普通 GGUF 由 PolyStrata 领跑（直接读文件，不转换），Basalt 只在它自己的原生包上排第一
- 设置里可以检查引擎更新。四个引擎（llama.cpp、Strata、PolyStrata、Basalt）都可以一键更新，更新前会先做一次启动测试，没通过就继续用旧版本，也可以随时切回上一个版本。如果新版本不能直接用你已经转换好的文件，更新前会告诉你转换要多大空间、多长时间，Plinth 不会自己开始转换，这个模型继续用旧版本。Strata 目前就是这种情况：0.1.75.1 的转换工具有变化，已转换的 Qwen4 文件需要重新转换（约 25 GB、约 60 分钟）
- 界面有简体中文和 English 两种语言

### 已知限制

**安装与更新**

- 安装包没有 Windows 代码签名（Authenticode），第一次运行时 Windows 可能弹出 SmartScreen 提示，请先核对上面的 SHA-256 再选择继续。应用更新用的签名和 Windows 代码签名是两回事，前者已经具备
- 应用自更新的地址、反馈和讨论区链接都指向 `Scorp1o117/plinth`。在仓库创建并发布第一个版本之前，检查更新找不到内容，反馈和讨论区链接也打不开。Star 只会打开仓库页，在页面上点 Star。开发测试用的旧配置里可能还留着早先的仓库地址
- 引擎更新只会安装校验值内置在 Plinth 里或由 GitHub 官方接口发布的版本（Basalt v0.7.1 的校验值内置在 Plinth 里）。只有下载镜像提供校验值的版本不会安装，界面显示“无法验证”。自己下载的版本可以从本地文件夹导入

**引擎与模型**

- Qwen4 的验证范围是同一台测试电脑（RTX 5070 Ti 16 GB）和固定的 SC117 文件集，其他文件会显示未验证提示，由引擎判断能否启动。显卡支持按各引擎自己的 Windows 包来分：Basalt 只有 Blackwell（RTX 50）内核，所以只排在 RTX 50 上；Strata 和 PolyStrata 还按受支持 Radeon 的 HIP 包参与排序，Strata 另有 Intel Arc Battlemage G31 的 SYCL 包，但这些包没有在这里的对应显卡上跑过
- PolyStrata 把约 11.5 GB 的逐层表映射进内存；空闲内存少于验证过的约 12 GB 时，Plinth 只提示，不会拦下启动，由引擎自己从磁盘分页，可能启动较慢。它在桌面里的完整运行证据还没有补齐，目前只有引擎层的验证
- Basalt 和 Strata、PolyStrata 一样列出在引擎列表里，默认可用。转换要写约 37 GB，只有你确认后才会开始。Plinth 现在固定官方 v0.7.1（发布说明写明支持 Qwen4-35B-A3B，可一键安装）。Basalt 的包属于做出它的 Basalt 版本：v0.6.2 做的包对 v0.7.x 算“需要重新转换”，Plinth 不会自己开始转换。这个 GGUF 直接给 v0.7.x 转换会失败，原因有两个：多了一层预测下一个词的层（共 41 层，而引擎要求层数是 4 的倍数），以及第 16 到 39 层的专家用 Q6_K 量化，而引擎对这种组合没有 GPU 解码内核。所以 Plinth 在官方转换工具之前自己做三步，官方转换工具本身不改：一是适配器把预测下一个词的层藏起来（只留 40 层主干），二是把这 24 个 Q6_K 的 down 专家张量重新编码成 Q8_0，写进约 6.85 GB 的临时文件，三是用这个文件自带的预测下一个词的层（blk.40）做出 MTP 草稿模型：先按 ggml 的方式还原成 BF16，写进约 1.7 GB 的临时文件夹，再由官方转换工具做 Q8_0 和 2 位编码。临时文件在包通过校验后删除（包共 38.7 GB，比不带草稿模型的包大约 0.3 GB，转换时磁盘峰值约 47 GB）。重新编码与 ggml 的做法一致，最大误差不超过 Q8_0 一步的一半加上缩放值取半精度的舍入（实测 0.557 步），相对均方误差 0.54%。测试电脑上整个转换用了约 5 分钟（306.6 秒），v0.7.1 加载了这个包并回答了问题：启动 11 到 23 秒，解码约 50 到 100 词元/秒，预填充 3,184 个词元的长提示约 585 词元/秒，并读到了提示末尾的内容；用到约 11 GB 内存和约 15.3 GB 显存。同样的三个提示在温度 0 下，v0.6.2 和 v0.7.1 的回答在前几十个字之后就不同了，但都通顺正确；v0.7.1 自己两次运行之间，三个提示里也有一个不同，没有做词元级别的对比。MTP 草稿模型在 v0.7.1 上加载成功并默认启用，接受了约 68% 到 73% 的草稿词元，草稿模型约占 0.3 GB 显存；短提示的解码速度没有明显变化，长提示（3,197 词元）有提升，但同样设置下两次运行本身就相差 20% 以上，不能算作测得的加速。温度 0 下开关草稿模型的回答是否完全一致没能证明：这个引擎在本机上同样设置、不开草稿模型时，两次重新启动的回答也会不同（原因没有证实），所以这个测试分不出草稿模型带来的差别。草稿模型的权重经过 Q5_K 再编码，比用官方检查点做的略不精确。验证范围仍是同一台测试电脑和同一个文件；其他模型会照常提供，先给出警告，跑不了时显示引擎自己的错误。v0.6.2 保留，旧包不动
- 旧的 MTP 权重可以原地升级：Plinth 能识别 11 个档位里 2026-12-07 之前下载的 Qwen4 分片 1，在你确认后用一个小的 BPDELTA1 补丁换成官方的新 MTP 权重。默认走安全路线：先把打补丁后的文件写在旁边，校验通过才原子替换，失败时原文件不动；只有在放不下第二份时才用带回滚日志的原地路线。桌面在模型卡上提示并等你确认，命令行是 `plinth models mtp-check` 和 `plinth models mtp-upgrade`。升级前后文件大小一样，只改 `mtp.*` 和 `blk.40.*`，主干（第 0 到 39 层）不变；补丁同样计入 `PLINTH_MAX_NEW_BYTES`
- Basalt 的原生 NVFP4 包是库里独立的模型，不会被自动换成用户选中的 GGUF：选中的 GGUF 始终按自己的转换运行（带兼容性提示）。在 Basalt 的准备页上会把它作为另一个模型推荐，名字是「SC117 Qwen4-35B-A3B abliterated，原生 Basalt 包」；只有当所选 GGUF 的固定摘要证明就是 SC117 的 abliterated 文件集时，才会说这是同一个模型的原生格式，否则明确说明是另一个模型（SC117 abliterated 权重），不是所选文件的加速副本。获取后它作为独立模型出现在模型库里（models/SC117/Qwen4-35B-A3B-abliterated-Basalt/main/，硬链接到 official/basalt，并记录摘要），到模型页选择它才会运行；被替换的包会在批准检查时拒绝。包是 34.4 GB，校验值固定在 Plinth 里；下载前会写明大小、下载和写入字节、目标磁盘和剩余空间。库里已有官方基础包时只需下载 4.17 GB 增量补丁，纯 Rust 流式应用，只读基础包，边写边校验两边的 SHA-256，先写 .partial，结果等于固定校验值才改名；基础包保持原样，补丁用完删除。命令行是 plinth engine get-pack basalt（--dry-run 不写任何东西，--patch/--base 可用本地文件），成功后同样会加入模型库。
- 内存估算现在和真正启动时用同一组参数：Flash Attention（`-fa`）与微批量（`-ub`，由预设和 `--batch-size` 决定）都来自启动解析出的结果。关掉 Flash Attention 会把分数矩阵放进显存，微批量越小计算和滑动窗口缓存越小，估算都按实际值算。估算落到 CPU 时，只有 llama.cpp 会真的用 `-ngl 0` 启动；Basalt、PolyStrata、Strata 是显卡引擎，仍按真实的显存需求检查，不够就拒绝。`plinth models fit`、网关自动加载和桌面里的判定卡用的是同一套结果
- `.basalt` 文件不再被当成 GGUF 解析：网关、模型列表和 `models fit` 通过文件本身构造模型，推荐顺序只把它交给 Basalt（Blackwell 显卡上，且是 Basalt 自己的原生包），`plinth run x.basalt` 直接选 Basalt，`--engine llama_cpp` 会报用法错误而不是去读 GGUF 头
- 在测试电脑上，CUDA 13 版 llama.cpp（b12971-cuda13）跑通了小模型（Qwen3-0.6B）的路径。Qwen4 在 CUDA 13 上没有验证，Vulkan 版 llama.cpp 也没有验证。llama.cpp 的草稿模型和 MTP 没有用真实草稿模型运行过（Basalt 的 MTP 见上一条）
- 兼容性快照是某一天的记录（本版为 2026-12-06 的趋势榜和下载榜各前 50，共 91 个仓库，68 个有结论，23 个写明了跳过或失败的原因）。显存、加载进度和非实时速度都是估算，界面上会标明

**网络与安全**

- 远程访问默认关闭。打开后使用明文 HTTP，只适合可信的局域网，跨网络请使用 VPN 或其他加密链路。远程管理和远程自动加载也默认关闭。Windows 防火墙的自动配置只验证到系统确认（UAC）弹出之前。只有在设置文件夹里存有“已确认开启”的记录、并且这条记录比 Windows 凭据管理器里最后一次“已关闭”的记录更新时，重启后才会保持开启；关闭远程访问会撤销这条记录，同时写入那条“已关闭”记录。如果设置、记录和凭据都写不进去，远程访问在本次会话里保持关闭，页面会提示下次启动可能不是关闭状态，请稍后再关一次，或检查凭据管理器和设置文件夹能否写入。凭据管理器读不出来时，启动一律是关闭的。从没有这类记录的旧版本升级后，第一次启动也是关闭的，需要重新开启一次
- Hugging Face Token 和网关密钥保存在 Windows 凭据管理器里，不再写进设置文件。旧版本留在设置文件里的明文值会在升级时迁移并清除。如果你曾经把 Token 输入过更早的构建，建议在 Hugging Face 上撤销并重新生成
- 诊断包和问题反馈会按已配置的密钥值和你的用户文件夹做脱敏，引擎的原始日志默认不附带。“报告问题”会先显示一份预览，你确认后才会打开浏览器。分享前请自己再看一遍
- 下载暂不支持限速，设置里会显示“暂不支持”
- 磁盘预算按模型库累计计算，覆盖下载、解压、转换和引擎更新。它不包含应用自更新的缓存，也不在多个进程之间共享额度
- 从 0.3.x 原型版迁移时，模型按引用带入，不迁移每个引擎的端口、旧引擎设置和缓存。迁移前会先备份到 `backup-0.3`，失败的项目可以重试。模型导入失败后会自动重试，包括第一次在内总共最多尝试三次，之后需要你在模型库里手动添加该文件夹。如果迁移中断，只剩备份文件夹，下次启动会按里面的清单接着迁移，不会当作已完成。更早的测试版可能留下“有失败、待办列表却为空”的迁移记录，这样的记录不会被当作完成：下次启动时 Plinth 会把旧的模型文件夹和现有模型库对照，已经在库里的不再重复添加，其余的重新导入，仍然失败的请在模型库里手动添加

### 第三方许可

安装包随附第三方许可声明（安装目录的 `licenses` 文件夹，也可在“帮助”里查看）：每个依赖和它的许可证都列在里面，包括四个发布包里没有自带许可文件的依赖（alloc-stdlib、selectors、webview2-com、webview2-com-sys），它们的 BSD-3-Clause、MPL-2.0 和 MIT 全文也在声明里。核对结果见 `docs/third-party-licenses.md`

---

## English

### Download and check

- Repository: `https://github.com/Scorp1o117/plinth` (the repository is not created yet; it has content only once it is published)
- Installer: `Plinth_0.1.0_x64-setup.exe` (Windows x64, per-user install, no administrator rights needed)
- SHA-256: `b57768081691a0419dbd8595df877a7f8fdae912f8479969e92d910f85d02fda`
- To check it, run `Get-FileHash .\Plinth_0.1.0_x64-setup.exe -Algorithm SHA256` in PowerShell. The result must match the value above.
- Project website: `https://plinth.sc117.org/` (what Plinth does, the download and the update notes).

### What this version does

- A Windows desktop app to find a model, check whether this PC can run it, download it and start it, and to serve it to other applications at the fixed local address `http://127.0.0.1:17870/v1`.
- The installer includes the command line, `plinth.exe`, next to the app (by default `%LOCALAPPDATA%\Plinth`). The "Command line" card in Settings shows where it is and copies the path, and has an "Add plinth to my PATH" switch (off by default, edits only your user PATH, removed again on uninstall). The command line and the app share one set of settings: with no flags the commands use the app's model library and gateway port, and `plinth status` sees the gateway the running app serves.
- Engines: llama.cpp, plus Strata, PolyStrata and Basalt for Qwen4-35B-A3B. All four are listed and can be started like llama.cpp; there is no setting to turn one on. Each specialist downloads the Windows package for this PC's card: CUDA 13, CUDA 12 for Pascal and Volta (and any card on a driver older than 580), AMD HIP for RDNA 1 to 4 and Strix Halo, and SYCL for Intel Arc Battlemage G31. In Plinth the three were really run on Qwen4-35B-A3B only, on one NVIDIA PC; the AMD, Intel and CUDA 12 packages were downloaded, checked and unpacked here but not run on their cards, and the UI says so. Another model is offered with a warning and the engine decides. On an RTX 50 a plain GGUF starts with PolyStrata, which reads the files in place with no conversion; Basalt is first only for its own native pack.
- Settings can check for engine updates. All four engines (llama.cpp, Strata, PolyStrata, Basalt) update with one click and run a start-up test first; if the test fails, the old build stays in use, and you can go back to the previous build at any time. If a new build cannot use the files you have already converted, the card says so before the update, with the conversion size and time. Plinth never starts a conversion by itself, and that model keeps using the old build. Strata is in this case today: the conversion tools changed in 0.1.75.1, so converted Qwen4 files need a new conversion (about 25 GB, about 60 minutes).
- The interface is available in Simplified Chinese and English.

### Known limits

**Install and updates**

- The installer has no Windows code signature (Authenticode), so Windows may show a SmartScreen warning on first run. Compare the SHA-256 above before you choose to continue. The signature that protects app updates is separate from Windows code signing, and it is in place.
- App self-update, feedback and the discussion links point at `Scorp1o117/plinth`. Until the repository is created and its first release is published, update checks find nothing and those links do not open a page. Star only opens the repository page, where you click Star. Developer test configurations may still hold an earlier repository address.
- Engine updates install only a build whose SHA-256 is pinned in Plinth or published by GitHub's own API (Basalt v0.7.1's is pinned in Plinth). A build whose checksum only a download mirror provides is not installed, and the card says "can't verify". A build you downloaded yourself can be imported from a local folder.

**Engines and models**

- Qwen4 was verified on one test PC (RTX 5070 Ti 16 GB) and the fixed SC117 file set. Other files carry an unverified warning, and the selected engine decides whether they can start. Which cards an engine is ranked on follows its own Windows packages: Basalt has Blackwell (RTX 50) kernels only, so it is ranked on an RTX 50 alone; Strata and PolyStrata are also ranked on AMD Radeon through their HIP packages and Strata on Intel Arc Battlemage G31 through its SYCL package, but those packages were not run on their cards here.
- PolyStrata maps about 11.5 GB of per-layer table into RAM; when less than the about 12 GB of free RAM the verified run had is available, Plinth says so and does not refuse, and the engine pages from disk, so it may load slowly. Its full run in the desktop app is not yet on record; only engine-level runs are.
- Basalt is listed and usable like Strata and PolyStrata. The conversion writes about 37 GB and starts only after you agree. Plinth now pins the official v0.7.1 (its release notes list Qwen4-35B-A3B as supported, one-click install). A pack belongs to the Basalt version that made it: a pack made by v0.6.2 needs converting again for v0.7.x, and Plinth never starts that by itself. Giving this GGUF straight to the v0.7.x converter fails for two reasons: it has an extra next-token layer (41 layers, and the engine wants a multiple of 4), and layers 16 to 39 use Q6_K down experts, a combination the engine has no GPU decode kernel for. So Plinth runs three steps of its own around the official converter, which stays unchanged: an adapter hides the next-token layer (40 trunk layers), a requantize step re-encodes those 24 Q6_K down-expert tensors as Q8_0 into a temporary file of about 6.85 GB, and a drafter step makes the MTP draft model from the file's own next-token layer (blk.40): it dequantizes the tensors as ggml does into a temporary BF16 folder of about 1.7 GB, and the official converter then does the Q8_0 and 2-bit encoding. The temporary files are deleted once the pack has passed its checks (the pack is 38.7 GB, about 0.3 GB more than one without a drafter, and the disk peak during conversion is about 47 GB). The re-encoding follows ggml's own Q8_0 rounding; the largest error is within half a Q8_0 step plus the half-precision rounding of the scale (0.557 of a step measured), and the relative RMS error is 0.54 %. On the test PC the whole conversion took about 5 minutes (306.6 s), and v0.7.1 loaded the pack and answered: 11 to 23 s to start, about 50 to 100 tokens/s decoding, about 585 tokens/s prefill on a 3,184-token prompt whose last paragraph it then summarized correctly, about 11 GB of RAM and about 15.3 GB of video memory. With the same three prompts at temperature 0, v0.6.2 and v0.7.1 give different but fluent and correct answers after the first few dozen characters; v0.7.1 also differs from itself between two sessions on one of the three prompts, and no token-level comparison was made. The MTP draft model loads on v0.7.1 and is used by default; it accepted about 68 to 73 % of the drafted tokens and takes about 0.3 GB of video memory. Decoding on short prompts is not clearly faster, the long prompt (3,197 tokens) is faster, and identical settings differ by 20 % or more between two runs, so this is not a measured speed-up. Whether the temperature-0 answers are identical with the draft model on and off could not be shown: on this PC the engine's answers also differ between two fresh starts with the same settings and no draft model (the cause is not confirmed), so this test cannot tell the draft model's effect apart. The draft model's weights went through Q5_K first, so it is a little less exact than one made from the official checkpoint. The verification is still one PC and one file; other models are still offered, with a warning first, and the engine's own error is shown if it cannot run them. v0.6.2 stays, and the old pack is untouched.
- Old MTP weights can be upgraded in place: Plinth recognises a Qwen4 shard 1 downloaded before 2026-12-07 in the 11 tiers and, after you confirm, applies a small BPDELTA1 patch that turns it into the official new MTP weights. The safe route is the default: the patched file is written next to the original and replaces it in one atomic rename only after its hash checks, and a failure leaves the original untouched; the in-place route with its rollback journal is used only when there is no room for a second copy. The desktop says so on the model card and waits for your confirmation, and the commands are `plinth models mtp-check` and `plinth models mtp-upgrade`. The size stays the same and only `mtp.*` and `blk.40.*` change, so the trunk (layers 0 to 39) is untouched; the patch counts against `PLINTH_MAX_NEW_BYTES`.
- Basalt's native NVFP4 pack is a model of its own and is never substituted for the GGUF the user selected: a selected GGUF always runs its own conversion (with the compatibility notice). The Basalt prepare page offers the pack as another model, named "SC117 Qwen4-35B-A3B abliterated, native Basalt pack"; only when the selected GGUF's pinned digests prove it is the SC117 abliterated file set does the offer say it is the same model in Basalt's native format, and otherwise it says plainly that it is another model (SC117 abliterated weights), not a faster copy of the selected file. Once got, it appears in the model library as its own model (models/SC117/Qwen4-35B-A3B-abliterated-Basalt/main/, a hardlink to official/basalt, with a digest record), and choosing it there runs it; a replaced pack is refused by the approval check. The pack is 34.4 GB with its SHA-256 pinned in Plinth, and the offer says its size, download and write bytes, target disk and free space before anything starts. When the library already holds the official base pack, only the 4.17 GB delta is downloaded: the applier is pure Rust and streaming, reads the base read-only, hashes both sides while writing, writes a .partial file and renames it only when the result is the pinned SHA-256; the base is untouched and the patch is deleted after. The command is plinth engine get-pack basalt (--dry-run writes nothing; --patch/--base take local files), and it adds the pack to the model library too.
- The memory estimate now uses the same settings the start will pass: Flash Attention (`-fa`) and the micro-batch (`-ub`, from the preset and `--batch-size`) come from the resolved launch. Flash Attention off materialises the score matrices in video memory, and a smaller micro-batch shrinks the compute and sliding-window buffers. When the estimate settles on the processor, only llama.cpp really starts with `-ngl 0`; Basalt, PolyStrata and Strata are card engines and keep their real video-memory check, refusing when it does not fit. `plinth models fit`, the gateway's auto-load and the desktop's verdict card use the same numbers.
- A `.basalt` file is no longer parsed as a GGUF: the gateway, the model list and `models fit` build the model from its file, the recommendation order only offers it to Basalt (on a Blackwell card, and only Basalt's own native pack), `plinth run x.basalt` picks Basalt, and `--engine llama_cpp` is a usage error instead of a GGUF header read.
- On the test PC, the CUDA 13 build of llama.cpp (b12971-cuda13) ran the small-model path (Qwen3-0.6B). Qwen4 on CUDA 13 is not verified, and neither is the Vulkan build. In llama.cpp, draft models and MTP were never run with a real draft model (Basalt's MTP is described above).
- The compatibility snapshot is dated. This version carries the one of 2026-12-06: the top 50 of the trending and the most-downloaded lists, 91 repositories in all, 68 with a verdict and 23 with the reason they were skipped or failed. VRAM, loading progress and non-live speed are estimates, and the interface says so.

**Network and security**

- Remote access is off by default. When on, it uses plain HTTP and is meant for a trusted local network; use a VPN or another encrypted link across networks. Remote management and remote auto-load are also off by default. The Windows Firewall setup was verified only up to the system (UAC) prompt. Remote access stays on after a restart only when the settings folder holds a record that "on" was confirmed and that record is newer than the last "turned off" entry in Windows Credential Manager. Turning remote access off withdraws the record and also writes that entry. If the settings, the record and the entry all cannot be written, remote access stays closed for this session and the page says the next start may not be closed, so turn it off again later or check that Credential Manager and the settings folder can be written. If Credential Manager cannot be read, the start is always closed. After an upgrade from a version that kept no such record, the first start is also closed and you turn it on once more.
- The Hugging Face token and the gateway keys are kept in Windows Credential Manager, not in the settings file. Plain values left in the settings file by an earlier build are moved and removed on upgrade. If you ever typed a token into a much earlier build, revoke it on Hugging Face and create a new one.
- Diagnostics bundles and issue reports redact the configured secrets by value and your user folders, and the engine's raw log is left out unless you ask for it. "Report an issue" shows a preview first, and the browser opens only after you confirm. Read it before you share it.
- The download speed limit is not supported yet, and Settings says so.
- The disk budget is counted per library and adds up downloads, unpacking, conversion and engine updates. It does not cover the app-update cache, and the allowance is not shared between processes.
- Migration from the 0.3.x prototype brings models in by reference. It does not carry over per-engine ports, old engine settings or caches. Files are backed up to `backup-0.3` first, and failed items can be retried. A failed model import is retried automatically, up to three tries in total including the first; after that you add that folder by hand from the model library. If a migration is interrupted and only the backup folder is left, the next start resumes from its manifest and does not treat the migration as finished. An earlier test build may have left a migration record that shows failures but an empty to-do list; such a record is not taken as finished. At the next start Plinth compares the old model folders with the models already in the library, skips those that are there, imports the rest again, and anything that still fails can be added by hand from the model library.

### Third-party licenses

The installer ships the third-party notices (the `licenses` folder in the install directory, and Help): every dependency and its license are listed, including the four whose packages carry no license file of their own (alloc-stdlib, selectors, webview2-com, webview2-com-sys); the full BSD-3-Clause, MPL-2.0 and MIT texts are in the notices too. The check is in `docs/third-party-licenses.md`.

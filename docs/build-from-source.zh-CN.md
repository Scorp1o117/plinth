# 从源码构建

[English](build-from-source.md) · [README](../README.zh-CN.md)

Windows 上需要 Windows 10 或 11 x64、Rust 1.85 或更新的版本（MSVC 工具链，`x86_64-pc-windows-msvc`）、带 Windows SDK 的 Visual Studio Build Tools；Node.js 只有桌面端的工具会用到。

```powershell
cargo test --workspace
cargo build --release -p plinth-cli                      # target\release\plinth.exe
cargo build -p plinth-desktop --features custom-protocol # 带界面的调试版桌面应用
```

Linux 上（支持下限 Ubuntu 24.04+）需要 Rust 1.85 或更新版本、给 Tauri CLI 用的 Node.js，以及 Tauri 2 的系统库：

```bash
sudo apt install libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev libappindicator3-dev librsvg2-dev patchelf
cd crates/plinth-desktop && npm ci   # 用 lockfile 装的 Tauri CLI，版本不会漂
cargo test --workspace
cargo build --release -p plinth-cli                      # target/release/plinth
cargo build -p plinth-desktop --features custom-protocol # 带界面的调试版桌面应用
```

安装包（NSIS，带更新签名）从 `crates/plinth-desktop` 构建；`pwsh scripts\release-build.ps1` 会先构建 `plinth.exe`，再用同一个提交构建应用，需要更新用的私钥（见文件头）。Linux 安装包走同样的步骤，写在 `.github/workflows/linux-package.yml` 里（`tauri build --bundles deb,appimage --config tauri.linux.json`，不需要签名私钥，在固定的 `ubuntu-24.04` runner 上构建，所以包只要求 glibc 2.39，不会要更新的）。`scripts\msvc-env.ps1` 是维护者用的便携工具链辅助脚本，正常装了 Rust 和 Build Tools 就不需要。`crates/plinth-desktop/tools` 里的验证脚本写进 `PLINTH_WORK` 指定的工作目录（默认是检出目录的上一级）。应用从哪里检查更新、链接指向哪里，都写在 `crates/plinth-desktop/release-config.env`。

## 仓库里有什么

| 路径 | 内容 |
| --- | --- |
| `crates/plinth-core` | 内容寻址文件库、模型清单、构建指纹 |
| `crates/plinth-hub` | 只读文件列表和 GGUF / safetensors 文件头判断 Hugging Face 模型：兼容性、显存估算、量化 |
| `crates/plinth-runtime` | 硬件信息、断点续传下载器、数据目录与设置 |
| `crates/plinth-engines` | 引擎适配、进程托管、统一本机网关、引擎更新 |
| `crates/plinth-audio-host` | 本地语音用的独立进程（sherpa-onnx），安装包里没有 |
| `crates/plinth-cli` | `plinth.exe`，给人也给 Agent 用的命令行 |
| `crates/plinth-desktop` | Tauri 2 桌面应用（纯 HTML、CSS 和 ES 模块，不用前端框架） |
| `site/` | 静态网站，<https://plinth.sc117.org/> |
| `docs/` | 架构说明、命令行契约、发布说明 |
| `docs/roadmap.md` | 版本文档：已发布版本、下一版本计划、推迟事项与已知限制 |
| [`byok-chat-guide.md`](byok-chat-guide.md) | 在 Plinth 中使用自带 API 密钥；其中选入上一轮问答的章节尚未发布 |
| `design/` | 令牌、图标、品牌标记、模拟图 |

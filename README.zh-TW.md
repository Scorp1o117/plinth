[English](README.md) · [简体中文](README.zh-CN.md) · **繁體中文** · [日本語](README.ja.md) · [한국어](README.ko.md)

<p align="center"><img src="docs/readme/banner.zh-TW.webp" alt="Plinth：石台備好了，就等你的模型" width="100%"></p>

**Plinth 讓大型語言模型穩穩跑在你自己的電腦上。** 挑一個模型，它會先判斷跑不跑得動，再幫你下載、啟動，並接好應用程式。免費開源，支援 Windows 和 Linux。

<p align="center">
<a href="https://plinth.sc117.org/download/windows/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-windows-dark.zh-TW.svg"><img src="docs/readme/button-windows-light.zh-TW.svg" alt="下載 Windows 版" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/deb/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-deb-dark.svg"><img src="docs/readme/button-deb-light.svg" alt="下載 Linux .deb" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/appimage/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-appimage-dark.svg"><img src="docs/readme/button-appimage-light.svg" alt="下載 Linux AppImage" height="48"></picture></a>
</p>

<p align="center">
<a href="https://plinth.sc117.org/">官方網站</a> · <a href="https://github.com/Scorp1o117/plinth/releases/latest">更新說明和 SHA-256</a> · <a href="https://github.com/Scorp1o117/plinth/issues/new/choose">回報問題</a>
</p>

<p align="center">
<a href="https://github.com/Scorp1o117/plinth/releases/latest"><img src="https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=%E7%89%88%E6%9C%AC&color=4b4f52" alt="最新版本"></a>
<a href="https://github.com/Scorp1o117/plinth/releases"><img src="https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%E4%B8%8B%E8%BC%89&color=4b4f52" alt="總下載次數"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/Scorp1o117/plinth?label=%E6%8E%88%E6%AC%8A&color=4b4f52" alt="授權條款"></a>
</p>

<a href="docs/readme/chat.en.webp"><img src="docs/readme/chat.en.webp" alt="Plinth 的聊天頁面：正在和本機執行的模型對話，每則回覆都標出速度（英文介面）" width="100%"></a>

## 先讀開頭，再決定要不要下載

模型跑不跑得動，關鍵資訊都寫在檔案最前面。Plinth 只讀這一小段，對照你的顯示記憶體（VRAM）、記憶體和硬碟，告訴你能不能跑、該下載哪個版本。不必等 40 GB 下載完，才發現跑不動。記憶體用量和速度都是估計值，介面上也會註明。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/check-dark.zh-TW.svg"><img src="docs/readme/check-light.zh-TW.svg" alt="檔案裡只有開頭一格被讀取並亮起，接著給出結論：Qwen3.8 27B，15.4 GB，放得下，顯示記憶體約用 14.3 GB，共 15.9 GB" width="100%"></picture>

## 應用程式接一次，模型隨時換

應用程式接的是 plinth，不是某個特定的模型。換了模型，位址還是同一個，應用程式裡完全不用改。Cherry Studio、LobeHub、Open WebUI、Chatbox、Cline 使用 OpenAI 格式，Claude Code 使用 Anthropic 格式，兩種 Plinth 都支援。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/plug-dark.svg"><img src="docs/readme/plug-light.svg" alt="六個應用程式分別接在 plinth 的六個字母上。下方的 p 放開一個模型，接上另一個，上面的應用程式一直連著" width="100%"></picture>

## 換引擎，不動模型

llama.cpp、Strata、PolyStrata、Basalt 都在清單裡。Plinth 會依你的顯示卡推薦一個，要用哪個由你決定。下載好的模型留在原處；如果引擎需要轉換後的副本，Plinth 會先問你。更新引擎時會先試跑，通過才取代舊版，之後也能退回。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/engines-dark.svg"><img src="docs/readme/engines-light.svg" alt="引擎石板一塊接一塊滑到模型下方，把前一塊推出去，模型始終在原位" width="100%"></picture>

## 資料留在你的電腦裡

模型在你自己的硬體上執行，對話內容也就留在這裡。不用註冊帳號，也沒有遙測。分享給其他裝置的功能預設關閉，需要時再開啟。只有當你用自己的 API 金鑰設定了外部服務，訊息才會離開這台電腦，而且每一則都要你確認。[Plinth 會連到哪些地方（英文）](docs/network-and-privacy.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.svg"><img src="docs/readme/home-light.svg" alt="光點在電腦螢幕裡飄動，碰到邊框就彈回來，沒有一個跑出去" width="100%"></picture>

## 還有這些功能

- **下載更放心。** 每個檔案都用 SHA-256 驗證，損壞的檔案會被隔離，不會裝進模型庫。模型來自 Hugging Face，預設先走鏡像站 `hf-mirror.com`；順序可以調整，也可以選用 ModelScope。
- **現有的模型直接用。** 匯入同一個磁碟上的資料夾時不會再複製一份。
- **參數自己調。** 上下文長度、GPU 層數和快取都能調整，每個模型可以儲存多組設定檔。
- **用數字說話。** 有即時監控，也有效能測試，可以在這台電腦上比較不同引擎。

<details>
<summary><b>更多截圖：尋找模型、引擎、即時監控</b></summary>

<br>

**尋找模型。** 每個結果都會標明這台電腦跑不跑得動。

<a href="docs/readme/find.en.webp"><img src="docs/readme/find.en.webp" alt="尋找模型頁面：標出能否順暢執行、檔案大小、預估顯示記憶體和硬碟空間（英文介面）" width="100%"></a>

**引擎。** 裝了哪些，哪個適合這張顯示卡。

<a href="docs/readme/engines.en.webp"><img src="docs/readme/engines.en.webp" alt="引擎頁面：四個引擎和已安裝的版本（英文介面）" width="100%"></a>

**即時監控。** 速度、第一個 token 的等待時間、上下文、顯示記憶體和 GPU 使用率。

<a href="docs/readme/monitor.en.webp"><img src="docs/readme/monitor.en.webp" alt="模型執行時的監控頁面（英文介面）" width="100%"></a>

</details>

## 三個步驟，開始第一次對話

1. **安裝。** 在 Windows 上直接執行安裝程式，不需要系統管理員權限。安裝程式還沒有程式碼簽章，所以 SmartScreen 會跳出警告：先核對發布頁面上的 SHA-256，再選 **其他資訊 → 仍要執行**。
2. **挑模型。** 搜尋一個，或匯入你已經有的檔案。看過判斷結果，再確認下載。中斷了可以續傳，每個檔案都會驗證。
3. **開始聊天。** 用建議的設定啟動模型，送出第一則訊息。

在 Linux 上，`.deb` 用 `sudo apt install ./<檔案名稱>` 安裝；AppImage 加上執行權限就能執行。系統需求、FUSE 和更新方式請看[安裝說明（英文）](docs/install.md#linux)。

## 接上你的應用程式

只要是能填 OpenAI 相容服務的應用程式，填入這兩項就行：

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth
```

Claude Code 用同一個位址，去掉 `/v1`。它的設定方式，以及從應用程式切換模型、同時跑多個模型、嵌入（embeddings）、關閉思考和錯誤代碼，都寫在[連接應用程式（英文）](docs/connect-apps.md)。想讓家中網路上的其他裝置也能用，請看[區域網路存取和管理頁面（英文）](docs/network-and-privacy.md#lan-access)。

## 四個引擎

| 引擎 | 模型檔案 | 顯示卡 |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | 直接用 GGUF | 都可以，沒有也行：CUDA、Vulkan 或 CPU |
| [Strata](https://github.com/Niko1221/Strata) | 專用的 `.strata`，或把 GGUF 轉換一次 | NVIDIA、AMD RX 6000 以上、Intel Arc G31 |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 直接用分成兩個檔案的 GGUF | NVIDIA、AMD RX 5000 以上 |
| [Basalt](https://github.com/jesdga95/basalt) | 專用的 `.basalt`，或先轉換 GGUF | NVIDIA RTX 50 |

**測試過的範圍：** Strata、PolyStrata 和 Basalt 只在一張 RTX 5070 Ti 16 GB 上，用 Qwen4-35B-A3B 實際跑過。其他模型和顯示卡也可以試，啟動前 Plinth 會提醒你。[哪張顯示卡用哪個引擎（英文）](docs/engines.md)

## 即將推出

語音辨識、語音合成、圖片生成。目前還不能使用。

## 系統需求和已知限制

- **Windows** 10 或 11，x64。
- **Linux** x86_64，glibc 2.39 以上，例如 Ubuntu 24.04 或 Debian 13。只在 WSL2 的 Ubuntu 24.04 上測試過，其他發行版和直接裝在電腦上的 Linux 都還沒測試。
- **建議使用 NVIDIA 顯示卡。** AMD、Intel 顯示卡或沒有獨立顯示卡也可以試。沒有 macOS 版。
- **轉換很佔空間。** GGUF 用在 Basalt 上約需 37 GB；用在 Strata 上約需 25 GB 和一個小時。兩者都會先問你。
- **還不能限制下載速度。**
- **區域網路分享沒有加密。** 只在信任的網路上使用，不要開放到網際網路。
- **應用程式介面目前只有簡體中文和英文。**

Windows 擋下引擎、出現錯誤 4551，或想了解其他限制？請看[安裝、系統需求和已知限制（英文）](docs/install.md)。

## 文件

詳細文件目前只有英文和簡體中文，以下連結都是英文版。

- [安裝、系統需求和已知限制](docs/install.md)
- [連接應用程式](docs/connect-apps.md) · [引擎](docs/engines.md) · [區域網路存取、管理頁面和隱私](docs/network-and-privacy.md)
- [用自己的 API 金鑰聊天](docs/byok-chat-guide.md)
- 給 Agent 和指令碼：[`plinth` 指令](docs/cli-for-agents.md)，支援 `--json` 輸出和固定的結束代碼，另有[現成的 skill](skills/plinth-cli/SKILL.md)
- [從原始碼建置，以及這個儲存庫的內容](docs/build-from-source.md) · [參與貢獻](CONTRIBUTING.md)

## 為石台添一塊石頭

Plinth 是 SC117 做的。如果它對你有幫助，歡迎透過 [Ko-fi](https://ko-fi.com/sc117)、[愛發電](https://ifdian.net/a/SC117)或[其他方式](https://sc117.org/support/)支持。

## 授權條款

[Apache License 2.0](LICENSE)，附 [NOTICE](NOTICE)。Copyright 2026 SC117。安全性問題請[私下回報](SECURITY.md)，不要開公開的 issue。

Plinth 建立在別人的引擎之上：感謝 llama.cpp、Strata、PolyStrata 和 Basalt，它們各自適用自己的授權條款。測試用的 Qwen4-35B-A3B 檔案來自 [SC117 的 Hugging Face](https://huggingface.co/SC117)。字型是資源圓體（[OFL 1.1](crates/plinth-desktop/ui/fonts/OFL.txt)）。Rust 套件列在[第三方聲明](crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt)，圖片素材列在[圖片聲明](docs/readme/NOTICE.md)。

這份繁體中文翻譯尚未經過母語人士審校。如果發現翻譯錯誤或讀起來不自然的地方，歡迎[開 issue 告訴我們](https://github.com/Scorp1o117/plinth/issues/new/choose)。

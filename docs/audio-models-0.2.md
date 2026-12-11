# 0.2.0 语音默认模型：ASR 与 TTS 选型（sherpa-onnx）

本文是 Plinth 0.2.0 的语音默认模型决策记录：文件转写（ASR，`POST /v1/audio/transcriptions`）挑一个默认模型，
朗读（TTS，`POST /v1/audio/speech`）挑一个默认模型，各带一个候补。选定依据来自 sherpa-onnx 官方模型页、
各模型归档里实际附带的许可证文件，以及 2026-12-11 在 owner 工作站上的实测。**本文不改任何代码**，也不把模型或音频
提交进仓库；所有下载与样本都在 `F:\Workspace\plinth\tmp\audio-select\` 下。

默认只是推荐：Plinth 不锁定模型，用户可以随时换；体积与耗时只用于提示，不用于阻止。

## 1. 结论

| 角色 | 选择 | 归档 | 下载 | 解包 | 4 线程实测 RTF |
|---|---|---|---|---|---|
| ASR 默认 | SenseVoice small int8（2024-07-17） | `sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2` | 155.4 MiB | 229.4 MiB | 0.028 |
| ASR 候补 | Whisper base（int8） | `sherpa-onnx-whisper-base.tar.bz2` | 197.9 MiB | 432.1 MiB（int8 子集 152.4 MiB） | 未实测 |
| TTS 默认 | MeloTTS zh_en | `vits-melo-tts-zh_en.tar.bz2` | 159.3 MiB | 182.4 MiB | 0.35 |
| TTS 候补 | Kokoro int8 multi-lang v1.1 | `kokoro-int8-multi-lang-v1_1.tar.bz2` | 140.2 MiB | 205.3 MiB | 1.55–1.63（慢于实时） |

一句话：**默认 ASR = SenseVoice small int8，默认 TTS = MeloTTS zh_en**。两者都小、都在 CPU 上跑得比实时快；
SenseVoice 中英都转得准，Melo 同一句话里的中英混排读得出来。另外两种用法（Whisper 的时间戳、Kokoro 的 103 个音色）
留在“候补”里，由用户自己换。

## 2. 判据、环境与方法

### 2.1 判据

1. 墙内无 VPN 也要能下载：Hugging Face 是身份源，ModelScope 或另一个完整镜像是兜底；不做静默换版本。
2. 不锁定：默认只是推荐，用户可以换模型。
3. 体积估算只提示，不阻止。
4. 面向从没用过命令行的人：默认必须小、在 CPU 上快、中英文都能用。
5. 许可证要能说清楚（允许随开源应用分发，还是只能用户自己下载）。

### 2.2 机器与工具

- CPU：AMD Ryzen Threadripper 3970X（32 核 / 64 线程，3.7 GHz），128 GB 内存，Windows 11 Home China 10.0.26300。
- 推理工具：sherpa-onnx 官方预编译 `sherpa-onnx-v2.0.4-win-x64-shared-MT-Release`（`sherpa-onnx-version.exe` 报
  `sherpa-onnx version : 2.0.4`，`Git SHA1: 4d40f91e`，onnxruntime 1.28.2），用 `sherpa-onnx-offline.exe` 与
  `sherpa-onnx-offline-tts.exe`，不用 Plinth 本体。
- 一律 `--provider=cpu --num-threads=4`，从不使用 GPU。
- RTF 取自工具自己打印的 `Real time factor (RTF): 处理时间 / 音频时长`，处理时间不含模型加载。ASR 一次调用转写多个
  文件时，RTF 是整批的合计值。
- 下载上限按任务规则执行：最多 2 个 ASR + 3 个 TTS，每个归档 < 400 MB，一个模型只下一份，不重复下载大文件。
- 每次运行前检查机器上没有 `cargo`/`rustc`/`link` 进程、`F:` 剩余 > 15 GB（日志里有每次运行前后的计数）。
  同一台机器上其他 worker 的构建会在运行之间开始和结束；4 线程在 32 物理核上没有核竞争，但 RTF 仍应视为
  “指示值”。Matcha 与 Kokoro 之间 50 倍的差距不是噪声。
- 所有尺寸都按 1 MiB = 1,048,576 字节折算，精确字节数见第 8 节。

### 2.3 代码现状（影响选型的硬约束）

`crates/plinth-audio-host` 目前只做 ASR，只暴露 `POST /v1/audio/transcriptions`，并且 `load_recognizer()` 只认两种模型目录：
Whisper（`encoder*.onnx` + `decoder*.onnx`）和 SenseVoice（`model*.onnx`）。Paraformer、Kokoro、Melo 都需要新代码，
不在本次范围内，但选型要照顾“下一步实现时改动最小”。

## 3. ASR 候选

| 候选 | 归档 | 下载 | 解包 | 语言 | 标点 | 时间戳 | 许可证 | 2.0.4 支持 |
|---|---|---|---|---|---|---|---|---|
| SenseVoice small int8 2024-07-17 | `sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2` | 155.4 MiB | 229.4 MiB | 中、英、日、韩、粤 | 有（`use_itn=1`） | 有（逐 token） | Apache-2.0 + FunASR 协议署名 | 是（实测） |
| Paraformer-zh-small 2024-03-09 | `sherpa-onnx-paraformer-zh-small-2024-03-09.tar.bz2` | 74.3 MiB | 79.5 MiB | 中文（宣称中英） | 无 | 无 | 归档内无 LICENSE，仓库无 license 标记 | 是（实测） |
| Whisper base | `sherpa-onnx-whisper-base.tar.bz2` | 197.9 MiB | 432.1 MiB | 99 种（含中英） | 有（模型自带） | 有（段级/词级可开） | MIT（OpenAI 权重） | 是（未实测） |

### 3.1 SenseVoice small int8（2024-07-17）

- 归档：`sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2`；下载 163,002,883 字节（155.4 MiB）；
  解包 240,506,435 字节（229.4 MiB），其中 `model.int8.onnx` 239,233,841 字节、`tokens.txt` 315,894 字节、
  `test_wavs/` 五条（zh、en、ja、ko、yue）。归档内没有 fp32 模型。
- 语言：中（普通话）、英、日、韩、粤，自动判别（`--sense-voice-language=auto`）。
- 标点与数字：`use_itn=1` 时输出标点并做数字归一（实测“开饭时间早上9点至下午5点。”）。
- 时间戳：输出逐 token 时间戳（实测 `timestamps` 字段非空）。
- 许可证：sherpa 导出归档里的 `LICENSE` 全文只有一行
  `Ref to https://github.com/modelscope/FunASR?tab=readme-ov-file#license`。上游模型卡
  （ModelScope `iic/SenseVoiceSmall`）写的是 `license: Apache License 2.0`；FunASR 仓库的 `MODEL_LICENSE`
  第 2.1 条写 “You are free to use, copy, modify, and share [FunASR Software] under the terms of this agreement.”，
  第 2.2 条要求 “you must attribute the source and author information and retain relevant model names”。
  结论：可随开源应用分发，需保留模型名与出处。
- 来源（均已实际取到或 HEAD 200）：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2`
  - Hugging Face（注意仓库名没有 `-int8-`，里面同时有 fp32 与 int8）：
    `https://huggingface.co/csukuangfj/sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17`
    （`model.int8.onnx` 239,233,841 字节，`tokens.txt` 315,894 字节，`LICENSE`，`test_wavs/`）
  - ModelScope：`https://www.modelscope.cn/models/iic/SenseVoiceSmall` —— 只有上游 PyTorch 权重，**不是** sherpa-onnx 的
    ONNX 导出，墙内用户拿它还得自己跑 `export-onnx.py`。
  - 本机访问 `https://hf-mirror.com/<同一路径>` 得到 308 跳回 `huggingface.co`（见 7.4，本机出口不在大陆）。
- 2.0.4：实测可用，一条命令即可：`--tokens=... --sense-voice-model=model.int8.onnx --sense-voice-use-itn=1`。

### 3.2 Paraformer-zh-small（2024-03-09）

- 归档：`sherpa-onnx-paraformer-zh-small-2024-03-09.tar.bz2`；下载 77,920,048 字节（74.3 MiB）；解包 83,407,459 字节
  （79.5 MiB），其中 `model.int8.onnx` 81,828,675 字节、`tokens.txt` 75,352 字节、`test_wavs/` 七条（含
  `2-zh-en.wav` 中英混排）、`config.yaml`。
- 语言：官方文档写 “This model does not support timestamps. It is a bilingual model, supporting both Chinese and
  English.（支持普通话、河南话、天津话、四川话等方言）”。实测中文与中英混排都好，纯英文很差（见第 4 节）。
- 标点：没有。时间戳：没有（文档明写，实测 `timestamps` 为空数组）。
- 许可证：归档里**没有** LICENSE 文件；HF 仓库 `csukuangfj/sherpa-onnx-paraformer-zh-small-2024-03-09` 没有 license 标记；
  来源仓库 `https://www.modelscope.cn/models/crazyant/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-onnx`
  的卡片里也没有 license 字段。同族的 `sherpa-onnx-paraformer-zh-2023-09-14` 在 HF 上标了 `apache-2.0`。
  结论：许可证状态不明，不作为默认。
- 来源：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-paraformer-zh-small-2024-03-09.tar.bz2`
  - Hugging Face：`https://huggingface.co/csukuangfj/sherpa-onnx-paraformer-zh-small-2024-03-09`（`model.int8.onnx` 81,828,675 字节）
  - ModelScope：`https://www.modelscope.cn/models/crazyant/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-onnx`
    （导出所依据的 ONNX 量化版；上游为 `damo/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-tensorflow1`）
- 2.0.4：实测可用（`--paraformer=model.int8.onnx`）。但 `plinth-audio-host` 目前不会加载 Paraformer。

### 3.3 Whisper base

- 归档：`sherpa-onnx-whisper-base.tar.bz2`；下载 207,557,382 字节（197.9 MiB）；解包 453,071,794 字节（432.1 MiB）。
  归档同时含 fp32 与 int8：`base-encoder.int8.onnx` 29,120,534 字节 + `base-decoder.int8.onnx` 130,672,026 字节
  （int8 子集共 152.4 MiB）；`base-encoder.onnx` 95,087,154 字节、`base-decoder.onnx` 196,548,998 字节。
- 语言：Whisper multilingual 的 99 种，含中英。标点：模型自身输出标点与大小写。时间戳：2.0.4 有
  `--whisper-enable-segment-timestamps` / `--whisper-enable-token-timestamps`。
- 许可证：权重来自 OpenAI Whisper，MIT（`https://github.com/openai/whisper/blob/main/LICENSE`，
  首行 `MIT License`、`Copyright (c) 2022 OpenAI`）。sherpa 的 HF 导出仓库没有 LICENSE 文件，导出脚本在
  Apache-2.0 的 k2-fsa/sherpa-onnx 里。结论：可随开源应用分发。
- 来源：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-whisper-base.tar.bz2`
  - Hugging Face：`https://huggingface.co/csukuangfj/sherpa-onnx-whisper-base`
  - ModelScope：没有对应的 sherpa-onnx 导出（`openai/whisper-base` 在 ModelScope 不存在，API 返回 `10010205001`）。
- 2.0.4：支持（`--whisper-encoder/--whisper-decoder`，本仓库 sidecar 已按这对文件加载）；**本次没有下载、没有实测**。

### 3.4 没有进入候选的 ASR

| 模型 | 归档大小 | 原因 |
|---|---|---|
| `sherpa-onnx-paraformer-zh-2023-09-14.tar.bz2` | 234,051,698 字节（223.2 MiB） | 支持时间戳、HF 标 apache-2.0，但归档内无 LICENSE，且 sidecar 不认 Paraformer；留给“中文为主 + 要时间戳”的场景 |
| `sherpa-onnx-fire-red-asr-large-zh_en-2025-02-16.tar.bz2` | 1,469,513,701 字节（1.37 GiB） | 体积超默认值 3 倍以上，不适合做默认 |
| `sherpa-onnx-dolphin-base-ctc-multi-lang-int8-2025-04-02.tar.bz2` | 80,671,385 字节（76.9 MiB） | 最小、HF 标 `license:apache-2.0`，文档写“40 种东亚/南亚/东南亚/中东语言 + 22 种中文方言”；值得下一轮实测 |
| `sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2025-09-09.tar.bz2` | 165,783,878 字节（158.1 MiB） | 同族新版，未实测，作为升级路径保留 |

## 4. ASR 实测（4 线程，CPU）

命令见第 10 节。SenseVoice 用它自带的 `zh.wav`、`en.wav`；Paraformer 用它自带的 `0.wav`、`1.wav`、`2-zh-en.wav`，
纯英文一条借用 SenseVoice 的 `en.wav`（同一文件，便于对比）。

| 模型 | 音频 | 音频时长 | 处理时间 | RTF | 转写结果 |
|---|---|---|---|---|---|
| SenseVoice | 自带 zh.wav + en.wav | 12.744 s | 0.357 s | 0.028 | 见下 |
| Paraformer-zh-small | 自带 0.wav + 1.wav + 2-zh-en.wav + 借用的 en.wav | 26.017 s | 0.230 s | 0.009 | 见下 |

SenseVoice：

- `zh.wav` → `开饭时间早上9点至下午5点。`（关掉 ITN 的参考输出是“开饭时间早上九点至下午五点”，一致）
- `en.wav` → `The tribal chieftain called for the boy and presented him with 50 pieces of code.`
  这一句在 sherpa-onnx 官方 SenseVoice 页面上就是同样的输出（`use_itn=1` 时把 “gold” 写成 “code”）；关掉 ITN 的参考是
  “the tribal chieftain called for the boy and presented him with fifty pieces of gold”。**这是上游模型自带的 ITN 误替换**，
  不是本机跑错。

Paraformer-zh-small：

- `0.wav` → `对我做了介绍啊那么我想说的是呢大家如果对我的研究感兴趣呢嗯`（参考“...感兴趣呢”，多一个“嗯”）
- `1.wav` → `重点呢想谈三个问题首先呢就是这一轮全球金融动荡的表现`（与参考一致，无标点）
- `2-zh-en.wav` → `yesterday was 星期一 today is tuesday 明天是星期三`（与参考一致，混排可用）
- 借用的 `en.wav` → `the driver chieved him calld for the boy and presented him at fifty pieces of good`
  （纯英文明显不可用）

结论：文件转写场景两者都远快于实时（约 36 倍 / 110 倍），速度差约 3 倍但不构成选择理由；中文准确度处同一水平，
**差别在于英文、标点、时间戳和许可证**。

## 5. TTS 候选

| 候选 | 归档 | 下载 | 解包 | 音色 | 采样率 | 许可证 | 2.0.4 支持 |
|---|---|---|---|---|---|---|---|
| Kokoro int8 multi-lang v1.1 | `kokoro-int8-multi-lang-v1_1.tar.bz2` | 140.2 MiB | 205.3 MiB | 103（含 55 中文女 + 45 中文男） | 24 kHz | Apache-2.0 | 是（实测） |
| Matcha zh-en | `matcha-icefall-zh-en.tar.bz2` + `vocos-16khz-univ.onnx` | 75.4 + 51.4 = 126.8 MiB | 142.3 MiB | 1（女声） | 16 kHz | Apache-2.0（ModelScope 卡片） | 是（实测，但英文读不出） |
| MeloTTS zh_en | `vits-melo-tts-zh_en.tar.bz2` | 159.3 MiB | 182.4 MiB | 1（女声） | 44.1 kHz | MIT | 是（实测） |

### 5.1 Kokoro int8 multi-lang v1.1

- 归档：`kokoro-int8-multi-lang-v1_1.tar.bz2`；下载 147,052,523 字节（140.2 MiB）；解包 215,227,172 字节（205.3 MiB），
  其中 `model.int8.onnx` 114,203,914 字节、`voices.bin` 53,790,720 字节、`lexicon-us-en.txt` 6,366,635 字节、
  `lexicon-zh.txt` 2,120,131 字节、jieba `dict/` 12.8 MB、若干 FST。
- 音色：103 个。`0 = af_maple`、`1 = af_sol`（美式女）、`2 = bf_vale`（英式女）、`3–57 = zf_001…zf_093`（中文女，55 个）、
  `58–102 = zm_…`（中文男，45 个）。24 kHz。
- 语言：sherpa-onnx 只接了中文和英文（模型本身多语，但导出只支持 en/zh）。中英混排在同一句里可用（见第 6 节）。
- 许可证：归档内 `LICENSE` 是完整的 Apache License 2.0（11,358 字节，第一行 `Apache License / Version 2.0, January 2004`）；
  上游 `hexgrad/Kokoro-82M-v1.1-zh` 的卡片是 `license: apache-2.0`。可随开源应用分发。
- 来源：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/kokoro-int8-multi-lang-v1_1.tar.bz2`
  - Hugging Face：`https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_1` —— **只有 fp32**
    （`model.onnx` 325,561,476 字节、`voices.bin` 53,790,720 字节），没有 int8 文件；要 int8 只能走 GitHub 归档。
  - ModelScope：`https://www.modelscope.cn/models/hexgrad/Kokoro-82M-v1.1-zh`（上游权重，不是 sherpa 导出）。
- 2.0.4：实测可用。注意 2.0 起 espeak 的 `--kokoro-data-dir/--kokoro-dict-dir` 已废弃，必须传
  `--kokoro-lexicon=lexicon-us-en.txt,lexicon-zh.txt`，否则中英都读不出。

### 5.2 Matcha zh-en

- 归档：`matcha-icefall-zh-en.tar.bz2` 79,033,838 字节（75.4 MiB），解包 95,344,444 字节（90.9 MiB），其中
  `model-steps-3.onnx` 75,717,082 字节、`lexicon.txt` 1,400,278 字节、`tokens.txt`、若干 FST；**必须另下**
  `vocos-16khz-univ.onnx` 53,882,848 字节（51.4 MiB），合计下载 126.8 MiB、解包 142.3 MiB。
- 音色：1 个（女声），16 kHz。语言：文档称中英。
- 许可证：归档与 HF 仓库里都没有 LICENSE 文件；来源 ModelScope 卡片
  `https://www.modelscope.cn/models/dengcunqin/matcha_tts_zh_en_20251010` 写 `license: Apache License 2.0`，
  卡片正文写“目前开源版本的权重免费可商用，其他代码需遵守原项目。”。可随开源应用分发（以卡片为准）。
- 来源：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/matcha-icefall-zh-en.tar.bz2`
    与 `https://github.com/k2-fsa/sherpa-onnx/releases/download/vocoder-models/vocos-16khz-univ.onnx`
  - Hugging Face：`https://huggingface.co/csukuangfj/matcha-icefall-zh-en`（`model-steps-3.onnx` 75,717,082 字节）
  - ModelScope：`https://www.modelscope.cn/models/dengcunqin/matcha_tts_zh_en_20251010` —— **三个 TTS 候选里唯一一个
    把 ONNX 本体（含 vocoder）放在 ModelScope 上的**，两个文件 `resolve/master/...` 都 HEAD 200。
- 2.0.4：实测可用（`--matcha-acoustic-model/--matcha-vocoder/--matcha-lexicon/--matcha-tokens`）。
  **但在 2.0.4 下它读不了英文**：归档里的 `lexicon.txt` 只有汉字+拼音，`^[A-Za-z]` 开头的词条为 0 个，英文词会被直接丢掉
  （第 6 节有波形与 ASR 证据）。这不是配置问题，是 2.0 起去掉 espeak 之后的路径限制。

### 5.3 MeloTTS zh_en

- 归档：`vits-melo-tts-zh_en.tar.bz2`；下载 167,006,755 字节（159.3 MiB）；解包 191,246,256 字节（182.4 MiB），
  其中 `model.onnx` 170,429,550 字节、`lexicon.txt` 6,837,671 字节（195,828 条）、`dict/`、`tokens.txt`。
- 音色：1 个（女声），44.1 kHz。语言：中文 + 英文，同一句混排可用；英文只能用 `lexicon.txt` 里有的词。
- **坑**：GitHub 归档里的 `model.int8.onnx` 是一个 133 字节的 Git-LFS 指针文件（内容以
  `version https://git-lfs.github.com/spec/v1` 开头），不是模型，不能加载。HF 仓库里的 `model.int8.onnx` 才是真的
  （53,517,430 字节）。所以要么用 `model.onnx`，要么从 HF 单独取 int8。
- 许可证：归档内 `LICENSE` 是 MIT（`Copyright (c) 2024 MyShell.ai` + “Permission is hereby granted, free of charge,
  to any person obtaining a copy…”）；上游 `myshell-ai/MeloTTS` 为 MIT，ModelScope 卡片 `license: mit`。可随开源应用分发。
- 来源：
  - GitHub Release：`https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-melo-tts-zh_en.tar.bz2`
  - Hugging Face：`https://huggingface.co/csukuangfj/vits-melo-tts-zh_en`（`model.onnx` 170,429,550 字节；
    `model.int8.onnx` 53,517,430 字节）
  - ModelScope：`https://www.modelscope.cn/models/myshell-ai/MeloTTS-Chinese`（上游 PyTorch，不是 ONNX）
- 2.0.4：实测可用（`--vits-model=model.onnx --vits-tokens --vits-lexicon`；2.0 起 `--vits-data-dir` 已废弃）。

### 5.4 没有进入候选的 TTS

| 模型 | 归档大小 | 原因 |
|---|---|---|
| `sherpa-onnx-zipvoice-distill-int8-zh-en-emilia.tar.bz2` | 109,162,785 字节（104.1 MiB） | 零样本音色克隆，必须额外给参考音频 + 参考文本，不适合“从没用过命令行的人” |
| `kokoro-int8-multi-lang-v1_0.tar.bz2` | 132,353,410 字节（126.2 MiB） | v1.0 只有 8 个中文音色，v1.1 更多且同样 Apache-2.0 |
| `kokoro-multi-lang-v1_1.tar.bz2`（fp32） | 364,855,331 字节（348.0 MiB） | 本次只测了 int8；再下一份 fp32 违反“一个模型只下一份”，未测 |

## 6. TTS 实测（4 线程，CPU）

三句文本：

- zh：`欢迎使用 Plinth，这是本地运行的语音合成。`
- en：`Plinth runs your models locally, with no cloud required.`
- mixed：`打开 Plinth，选择 Qwen4 模型，然后点 Start。`

| 模型 / 音色 | 文本 | 音频时长 | 处理时间 | RTF | 峰值 | 削波 | 首静音 | 尾静音 |
|---|---|---|---|---|---|---|---|---|
| Kokoro af_maple（默认 sid 0） | zh | 3.742 s | 6.814 s | 1.821 | −11.7 dBFS | 0 | 0.06 s | 0.22 s |
| Kokoro af_maple | en | 3.208 s | 5.757 s | 1.795 | −14.0 dBFS | 0 | 0.06 s | 0.18 s |
| Kokoro af_maple | mixed | 3.091 s | 5.415 s | 1.752 | −13.7 dBFS | 0 | 0.06 s | 0.18 s |
| Kokoro zf_001（sid 3） | zh | 4.122 s | 6.382 s | 1.548 | −8.1 dBFS | 0 | 0.08 s | 0.18 s |
| Kokoro zf_001 | en | 3.587 s | 5.659 s | 1.578 | −8.0 dBFS | 0 | 0.12 s | 0.14 s |
| Kokoro zf_001 | mixed | 3.248 s | 5.288 s | 1.628 | −8.7 dBFS | 0 | 0.06 s | 0.14 s |
| Matcha 唯一音色 | zh | 3.494 s | 0.129 s | 0.037 | −1.5 dBFS | 0 | 0.18 s | 0.12 s |
| Matcha 唯一音色 | en | 1.135 s | 0.081 s | 0.071 | −12.2 dBFS | 0 | 0.18 s | 0.12 s |
| Matcha 唯一音色 | mixed | 2.877 s | 0.101 s | 0.035 | −2.6 dBFS | 0 | 0.14 s | 0.12 s |
| Melo 唯一音色 | zh | 3.448 s | 1.226 s | 0.356 | −16.2 dBFS | 0 | 0.14 s | 0.18 s |
| Melo 唯一音色 | en | 3.971 s | 1.330 s | 0.335 | −15.1 dBFS | 0 | 0.16 s | 0.18 s |
| Melo 唯一音色 | mixed | 4.040 s | 1.431 s | 0.354 | −17.5 dBFS | 0 | 0.30 s | 0.18 s |

削波统计按 16 bit 满刻度 ±32767；三个模型都没有削波。Melo 的电平最低（峰值 −15…−17.5 dBFS），Kokoro 居中，
Matcha 最高（−1.5…−2.6 dBFS，中文与混排接近满刻度）。首尾静音都在 0.3 s 以内，没有“开头丢字”式的长静音。

**English 是否真的读了**：把每条合成音频再用 SenseVoice（`use_itn=0`）转写一遍，作为客观旁证：

| 样本 | ASR 听到的 |
|---|---|
| kokoro-af_maple-zh | `欢迎使用 plans 这是本地运行的语音合成` |
| kokoro-af_maple-en | `cllinth runs your models locally with no cloud required` |
| kokoro-af_maple-mixed | `da k pth xnzo yang hod start`（判为英文，中文完全没出来） |
| kokoro-zf_001-zh | `欢迎使用 plan 这是本地运行的语音合成` |
| kokoro-zf_001-en | `paint rent models locally with no cloud required` |
| kokoro-zf_001-mixed | `打开 plan 选择模型然后点 start` |
| matcha-zh_en-single-zh | `欢迎使用用这是本地运行的语音合成` |
| matcha-zh_en-single-en | `グえう`（判为日文；对应 1.135 s 里只有 0.58 s 非静音） |
| matcha-zh_en-single-mixed | `打开选择 n 模型然后后点` |
| melo-zh_en-single-zh | `欢迎使用 client 这是本地运行的语音合成` |
| melo-zh_en-single-en | `ple influence your models locally with no cloud required` |
| melo-zh_en-single-mixed | `打开 clean 选择 two w言然后点 start` |

可以确定的事实：

1. **Matcha 完全没有读英文**。纯英文句只出 1.135 s 音频、其中 0.58 s 非静音，ASR 听到的是日文乱码；混排句里
   “Plinth”“Start” 都没出现。原因在 5.2：它的 `lexicon.txt` 里 0 条英文词条。
2. **Kokoro 的中英混排要看音色**。`zf_001`（中文女）读混排基本正确（ASR 听到“打开 plan 选择模型然后点 start”）；
   默认 `af_maple`（美式女）读同一句中文时，ASR 一个中文词都识别不出来。**如果上 Kokoro，中文必须选 zf_/zm_ 音色，
   不能用 sid 0。**
3. **Melo 英文有声音、但只按自己的词典念**。纯英文句 ASR 听成 “ple influence your models locally…”，
   “Plinth” 被读成近似 client/clean；“Qwen4” 不在词典里，被念成 “two w”。
4. **“Qwen4” 三个模型都读不出来**：三个词典里 `qwen` 都是 0 条。这是“未知英文词怎么办”的产品问题
   （逐字母拼读、还是跳过），不是某个模型的缺陷。
5. `Plinth` 在 Kokoro 与 Melo 的英文词典里都有（`plinth p l ih n th` / `plinth p l ˈ ɪ n θ`），能读；ASR 听成
   “plans/pin/client” 是识别误差。

## 7. 建议

### 7.1 默认 ASR：SenseVoice small int8（2024-07-17）

理由：

- 155 MiB 下载 / 229 MiB 解包，是三个候选里唯一在本次实测中同时做到“中英都准 + 有标点 + 有时间戳”的。
- 4 线程 RTF 0.028（约 36 倍实时）：转写 13 秒音频只要 0.36 秒。
- Apache-2.0 + FunASR 署名，可随开源应用分发。
- `plinth-audio-host` 现在就能加载它（`model*.onnx` + `tokens.txt`），0.2.0 不需要新的模型加载代码。
- 中文输出直接带标点，适合“把会议录音变成一段话”这种默认场景。

候补：**Whisper base**（MIT、99 语言、时间戳）。适合需要字幕时间戳、或明确要“跟中文无关的多语种”的用户。
本次没测它的速度与中文质量，只能说许可证最干净、sidecar 也原生支持（encoder/decoder 一对文件），换过去不需要改代码。

不推荐 Paraformer-zh-small 做默认：它最小最快（74 MiB、RTF 0.009）、中文也准，但英文明显不可用、没有标点/时间戳、
归档里没有许可证文件，而且 sidecar 目前不认 Paraformer。它适合“只做中文、且愿意接受许可证待确认”的场景。

### 7.2 默认 TTS：MeloTTS zh_en

理由：

- MIT，许可证最干净；159 MiB 下载、单音色、44.1 kHz，界面上不需要“选音色”这一步。
- 4 线程 RTF 0.35（约 3 倍实时）：一篇 5 分钟的文章约 1.7 分钟合成完，普通笔记本也能接受。
- 中英混排真的出声：中文句、英文句、混排句都有音频，英文按自己的词典念（含 `plinth`）。
- HF 上同时有 fp32 与真正的 int8 文件，可按机器选择。

候补：**Kokoro int8 multi-lang v1.1**。103 个音色（55 中文女 + 45 中文男），Apache-2.0，中文音色读混排最自然。
代价是慢：4 线程 RTF 1.55–1.82，5 分钟文章要 8 分钟以上，而且默认音色是美式女声，中文必须显式选 `zf_`/`zm_`。
适合“愿意等、要音色”的用户，不适合作默认。

不推荐 Matcha 做 0.2.0 的默认：它快得多（RTF 0.035）、体积最小，但 2.0.4 下英文直接丢失，违背“中英都要”的
硬要求。等 sidecar 支持按语言切换模型时，它可以做“纯中文模式”的默认。

### 7.3 会改变结论的事实

- 如果 0.2.0 只需要中文：Matcha（0.035 RTF、126 MiB）比 Melo 更合适。
- 如果“朗读”必须支持音色选择：Kokoro 的 103 个音色值得为它接受 RTF 1.5–1.8，或等 fp32 的速度数据。
- 如果许可证必须零争议：Whisper base（MIT）+ Kokoro（Apache-2.0）是最稳的一对，代价是 Whisper 的中文与速度未知。
- 如果墙内下载是硬门槛：见 7.4。TTS 里只有 Matcha 的 ONNX 本体在 ModelScope 上有；ASR 里是 crazyant 的 Paraformer，
  SenseVoice 与 Whisper 在 ModelScope 上只有上游权重。

### 7.4 明确没有验证的事

1. **墙内可达性没有在墙内测过**。本机出口 IP 在美国（134.195.101.180），`hf-mirror.com` 对本机一律
   308 跳回 `huggingface.co`（连 `bert-base-uncased` 都如此），所以这次无法判断 hf-mirror 对大陆用户是否生效。
   可以确认的是：**没有任何一个 sherpa-onnx ONNX 导出被放进 ModelScope**（`csukuangfj/*` 在 ModelScope 全部 404）；
   ModelScope 上只有上游权重（SenseVoice、Kokoro、Melo），以及 Matcha zh-en 与 crazyant Paraformer 的 ONNX。
   GitHub Release 在墙内通常可用但慢，这是目前所有候选的共同下载路径。0.2.0 若要满足“无 VPN 也能下载”，
   需要另做镜像（把归档放进 ModelScope）或把 ModelScope 上游仓库接进 sidecar，这次没有做。
2. **Whisper base 没有实测**（速度、中文准确度都不知道），只核对了归档大小、许可证与 sidecar 加载路径。
3. **Kokoro fp32 没有测**；int8 慢到 1.5–1.8 RTF 有可能是 int8 量化本身（LSTM 类算子在 onnxruntime 上偏慢），
   也可能是 4 线程不够。需要再下一份 348 MiB 的 fp32 才能判断，本次按“一个模型只下一份”没做。
4. **没有人试听**。第 6 节只有波形与 ASR 旁证（时长、峰值、削波、首尾静音、英文有没有读出来），没有音质判断；
   音色好不好听要 owner 自己听。
5. **TTS 还没进 sidecar**。`plinth-audio-host` 现在只有 `/v1/audio/transcriptions`，`/v1/audio/speech` 是 0.2.0 的新代码；
   上面所有 TTS 数字都是用官方 CLI 量的，不是用 Plinth 量的。
6. **Paraformer-zh-small 的许可证状态不明**（归档无 LICENSE、HF 无 license 标记、来源卡片无 license 字段），
   本文只陈述事实，不做法律判断。

## 8. 下载与磁盘

本次实际下载（全部在 `F:\Workspace\plinth\tmp\audio-select\`，未提交）：

| 文件 | 字节 | MiB | 用途 |
|---|---|---|---|
| `sherpa-onnx-v2.0.4-win-x64-shared-MT-Release.tar.bz2` | 33,731,595 | 32.2 | 2.0.4 预编译 CLI 工具 |
| `sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17.tar.bz2` | 163,002,883 | 155.4 | ASR 候选 1 |
| `sherpa-onnx-paraformer-zh-small-2024-03-09.tar.bz2` | 77,920,048 | 74.3 | ASR 候选 2 |
| `kokoro-int8-multi-lang-v1_1.tar.bz2` | 147,052,523 | 140.2 | TTS 候选 1 |
| `matcha-icefall-zh-en.tar.bz2` | 79,033,838 | 75.4 | TTS 候选 2 |
| `vocos-16khz-univ.onnx`（Matcha 必需 vocoder） | 53,882,848 | 51.4 | TTS 候选 2 的声码器 |
| `vits-melo-tts-zh_en.tar.bz2` | 167,006,755 | 159.3 | TTS 候选 3 |
| **下载合计** | **721,630,490** | **688.2** | |

解包后：SenseVoice 240,506,435 + Paraformer 83,407,459 + Kokoro 215,227,172 + Matcha 95,344,444 + Melo 191,246,256 +
vocoder 53,882,848 + 工具 93,157,844 = 972,772,458 字节（927.7 MiB）。

工作目录 `F:\Workspace\plinth\tmp\audio-select` 合计 **1,643,884,385 字节（1.53 GiB）**（含原始归档、解包目录、
12 条样本 WAV、日志与脚本）。仓库里没有新增任何二进制。

## 9. 样本 WAV

全部在 `F:\Workspace\plinth\tmp\audio-select\samples\`：

| 文件 | 时长 | 采样率 |
|---|---|---|
| `kokoro-af_maple-zh.wav` | 3.742 s | 24 kHz |
| `kokoro-af_maple-en.wav` | 3.208 s | 24 kHz |
| `kokoro-af_maple-mixed.wav` | 3.091 s | 24 kHz |
| `kokoro-zf_001-zh.wav` | 4.122 s | 24 kHz |
| `kokoro-zf_001-en.wav` | 3.587 s | 24 kHz |
| `kokoro-zf_001-mixed.wav` | 3.248 s | 24 kHz |
| `matcha-zh_en-single-zh.wav` | 3.494 s | 16 kHz |
| `matcha-zh_en-single-en.wav` | 1.135 s | 16 kHz |
| `matcha-zh_en-single-mixed.wav` | 2.877 s | 16 kHz |
| `melo-zh_en-single-zh.wav` | 3.448 s | 44.1 kHz |
| `melo-zh_en-single-en.wav` | 3.971 s | 44.1 kHz |
| `melo-zh_en-single-mixed.wav` | 4.040 s | 44.1 kHz |

这些 WAV 和模型都不进仓库。

## 10. 复现命令

工具解包目录用 `<bin>` 表示。所有命令都是 CPU、4 线程。

ASR，SenseVoice（用它自带的测试音频）：

```bash
<bin>/sherpa-onnx-offline.exe \
  --tokens=sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/tokens.txt \
  --sense-voice-model=sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/model.int8.onnx \
  --sense-voice-use-itn=1 --num-threads=4 --provider=cpu \
  sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/test_wavs/zh.wav \
  sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/test_wavs/en.wav
```

ASR，Paraformer-zh-small：

```bash
<bin>/sherpa-onnx-offline.exe \
  --tokens=sherpa-onnx-paraformer-zh-small-2024-03-09/tokens.txt \
  --paraformer=sherpa-onnx-paraformer-zh-small-2024-03-09/model.int8.onnx \
  --num-threads=4 --provider=cpu \
  sherpa-onnx-paraformer-zh-small-2024-03-09/test_wavs/0.wav \
  sherpa-onnx-paraformer-zh-small-2024-03-09/test_wavs/1.wav \
  sherpa-onnx-paraformer-zh-small-2024-03-09/test_wavs/2-zh-en.wav \
  sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17/test_wavs/en.wav
```

TTS，Kokoro（中英混排必须同时给两个 lexicon；`--sid` 换成 0 就是默认音色）：

```bash
<bin>/sherpa-onnx-offline-tts.exe \
  --kokoro-model=kokoro-int8-multi-lang-v1_1/model.int8.onnx \
  --kokoro-voices=kokoro-int8-multi-lang-v1_1/voices.bin \
  --kokoro-tokens=kokoro-int8-multi-lang-v1_1/tokens.txt \
  --kokoro-lexicon=kokoro-int8-multi-lang-v1_1/lexicon-us-en.txt,kokoro-int8-multi-lang-v1_1/lexicon-zh.txt \
  --sid=3 --num-threads=4 --provider=cpu \
  --output-filename=samples/kokoro-zf_001-mixed.wav \
  "打开 Plinth，选择 Qwen4 模型，然后点 Start。"
```

TTS，Matcha（注意 `--matcha-lexicon`，2.0 起 espeak 目录已废弃）：

```bash
<bin>/sherpa-onnx-offline-tts.exe \
  --matcha-acoustic-model=matcha-icefall-zh-en/model-steps-3.onnx \
  --matcha-vocoder=vocos-16khz-univ.onnx \
  --matcha-lexicon=matcha-icefall-zh-en/lexicon.txt \
  --matcha-tokens=matcha-icefall-zh-en/tokens.txt \
  --num-threads=4 --provider=cpu \
  --output-filename=samples/matcha-zh_en-single-zh.wav \
  "欢迎使用 Plinth，这是本地运行的语音合成。"
```

TTS，Melo（用 `model.onnx`，归档里的 `model.int8.onnx` 是 LFS 指针）：

```bash
<bin>/sherpa-onnx-offline-tts.exe \
  --vits-model=vits-melo-tts-zh_en/model.onnx \
  --vits-tokens=vits-melo-tts-zh_en/tokens.txt \
  --vits-lexicon=vits-melo-tts-zh_en/lexicon.txt \
  --num-threads=4 --provider=cpu \
  --output-filename=samples/melo-zh_en-single-en.wav \
  "Plinth runs your models locally, with no cloud required."
```

校验合成音频的客观指标：

```bash
python analyze_wav.py samples/*.wav
```

（`analyze_wav.py` 是本次写在 `F:\Workspace\plinth\tmp\audio-select\` 里的纯标准库脚本，只报时长、峰值、削波、
首尾静音与最长内部停顿，不判断音质。）

## 11. 许可证原文摘录与链接

| 模型 | 原文 | 链接 |
|---|---|---|
| SenseVoice small | 归档 `LICENSE` 全文：`Ref to https://github.com/modelscope/FunASR?tab=readme-ov-file#license`；上游卡片 `license: Apache License 2.0`；FunASR 协议 2.1 “You are free to use, copy, modify, and share [FunASR Software] under the terms of this agreement.”、2.2 要求署名并保留模型名 | [LICENSE](https://github.com/modelscope/FunASR/blob/main/MODEL_LICENSE)、[卡片](https://www.modelscope.cn/models/iic/SenseVoiceSmall) |
| Paraformer-zh-small | 归档内无 LICENSE；HF 仓库无 license 标记；来源卡片无 license 字段（同族 `paraformer-zh-2023-09-14` 的 HF 卡片为 `apache-2.0`） | [HF 仓库](https://huggingface.co/csukuangfj/sherpa-onnx-paraformer-zh-small-2024-03-09)、[来源卡片](https://www.modelscope.cn/models/crazyant/speech_paraformer_asr_nat-zh-cn-16k-common-vocab8358-onnx) |
| Whisper base | `MIT License` / `Copyright (c) 2022 OpenAI` / “Permission is hereby granted, free of charge, to any person obtaining a copy…” | [LICENSE](https://github.com/openai/whisper/blob/main/LICENSE) |
| Kokoro multi-lang v1.1 | 归档 `LICENSE` 为完整 Apache License 2.0 正文：“Apache License / Version 2.0, January 2004 / http://www.apache.org/licenses/”；上游卡片 `license: apache-2.0` | [归档内 LICENSE](https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_1/blob/main/LICENSE)、[上游卡片](https://www.modelscope.cn/models/hexgrad/Kokoro-82M-v1.1-zh) |
| Matcha zh-en | 来源卡片 `license: Apache License 2.0`；正文“目前开源版本的权重免费可商用，其他代码需遵守原项目。”归档与 HF 仓库内无 LICENSE 文件 | [来源卡片](https://www.modelscope.cn/models/dengcunqin/matcha_tts_zh_en_20251010) |
| MeloTTS zh_en | `Copyright (c) 2024 MyShell.ai` + MIT 正文“Permission is hereby granted, free of charge, to any person obtaining a copy…”；ModelScope 卡片 `license: mit` | [归档内 LICENSE](https://huggingface.co/csukuangfj/vits-melo-tts-zh_en/blob/main/LICENSE)、[上游](https://github.com/myshell-ai/MeloTTS/blob/main/LICENSE) |

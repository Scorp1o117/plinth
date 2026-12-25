# 四个引擎

[English](engines.md) · [README](../README.zh-CN.md)

四套引擎都直接列出、可以直接启动，安装包里不带任何引擎。每个包都按这台电脑的显卡按需下载，并核对官方的 SHA-256。

| 引擎 | 上游 | 读取什么 | 在哪运行 |
| --- | --- | --- | --- |
| **llama.cpp** | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | 直接读 GGUF，不需要转换 | Windows 与 Linux：CPU、Vulkan 或 CUDA 12/13 版；推荐顺序里永远是最后一项 |
| **Strata** | [Niko1221/Strata](https://github.com/Niko1221/Strata) | 原生 `.strata` 包，或转换一次的 GGUF（目前是 Qwen4-35B-A3B） | NVIDIA CUDA 12（Pascal、Volta，或驱动低于 580）与 CUDA 13、AMD HIP（RX 6000 / 7000 / 9000）、Intel Arc Battlemage G31 SYCL |
| **PolyStrata** | [simplexai-labs/PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 双分片 GGUF 原地读取，不需要转换 | NVIDIA CUDA 13、AMD HIP（RDNA 1-4 与核显，例如 Strix Halo） |
| **Basalt** | [jesdga95/basalt](https://github.com/jesdga95/basalt) | 原生 `.basalt` 包；普通 GGUF 要先转换，也就是 Basalt 自己说的那条更慢的路 | 只跑 RTX 50（Blackwell）；已验证官方 v0.7.1，Plinth 不锁版本，其他版本或自行构建的也能导入并启动 |

0.2.2 还能用你已有的 NInfer 构建来跑原生 `.ninfer` 模型。Plinth 直接使用那个文件夹，不提供 NInfer 下载。

## Plinth 推荐哪个引擎

顺序是一张按显卡档位排的表；某个引擎对这个模型一条路都没有时，它自己的判断会把这行去掉。`--engine` 永远压过这个顺序。

| 显卡 | 顺序 |
| --- | --- |
| RTX 50（Blackwell），普通 GGUF | PolyStrata → Strata → Basalt → llama.cpp |
| RTX 50，Basalt 原生包 | Basalt |
| RTX 30 / 40（Ampere、Ada） | PolyStrata → Strata → llama.cpp |
| RTX 20 / GTX 16（Turing） | Strata → PolyStrata → llama.cpp |
| GTX 10 / V100（Pascal、Volta），或驱动低于 CUDA 13 的下限 | Strata（CUDA 12）→ llama.cpp（PolyStrata 会列出，但注明没有对应的包） |
| AMD RDNA 3、RDNA 4 与 Strix Halo | Strata → PolyStrata → llama.cpp |
| AMD RDNA 2（RX 6000） | llama.cpp → Strata → PolyStrata |
| AMD RDNA 1（RX 5000） | PolyStrata → llama.cpp（Strata 会列出，但注明没有对应的包） |
| Intel Arc Battlemage G31 | Strata（SYCL）→ llama.cpp；其他 Arc 显卡由 llama.cpp 领跑 |
| 没有受支持的显卡，或只用 CPU | llama.cpp |

如果一个 GGUF 只有 Basalt 这一个专用引擎能用，llama.cpp 会排在第一，Basalt 留给愿意转换的人。以代码旁边的表为准：[`crates/plinth-engines/README.md`](../crates/plinth-engines/README.md)。

## 测过什么

只有一台 RTX 5070 Ti 16 GB 真跑过，用的是 SC117 文件集里的 Qwen4-35B-A3B。AMD、Intel 和 CUDA 12 的包只在这里做到下载、校验和解压，没有在对应显卡上跑过，每张模型卡上都会照实说明。其他模型会先给出警告，由引擎决定能不能跑，跑不了时直接显示引擎自己的报错。

## 转换、内存和上下文

GGUF 用在 Basalt 上要先转换，约 37 GB；Strata 的一次转换约 25 GB、约 60 分钟。两者都会先问你。PolyStrata 会把约 11.5 GB 映射进内存。这些和双卡 Strata 的上下文问题，见[系统要求和已知限制](install.zh-CN.md#系统要求和已知限制)。

## 更新

每个引擎都能一键更新，更新前先做启动测试。没通过就继续用旧版，任何版本都能回滚。

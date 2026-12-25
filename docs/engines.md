# The four engines

[简体中文](engines.zh-CN.md) · [README](../README.md)

All four engines are listed and start like any other; nothing is bundled in the installer. Each build is downloaded on demand for this PC's card and checked against its official SHA-256.

| Engine | Upstream | What it reads | Where it runs |
| --- | --- | --- | --- |
| **llama.cpp** | [ggml-org/llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF directly, no conversion | Windows and Linux: processor, Vulkan, or CUDA 12/13 builds; always the last fallback |
| **Strata** | [Niko1221/Strata](https://github.com/Niko1221/Strata) | a native `.strata` pack, or a GGUF converted once (Qwen4-35B-A3B today) | NVIDIA CUDA 12 (Pascal, Volta, or a driver older than 580) and CUDA 13, AMD HIP (RX 6000 / 7000 / 9000), Intel Arc Battlemage G31 SYCL |
| **PolyStrata** | [simplexai-labs/PolyStrata](https://github.com/simplexai-labs/PolyStrata) | dual-shard GGUF in place, no conversion | NVIDIA CUDA 13, AMD HIP (RDNA 1 to 4 and the integrated parts, such as Strix Halo) |
| **Basalt** | [jesdga95/basalt](https://github.com/jesdga95/basalt) | a native `.basalt` pack; a plain GGUF is converted first, the slower route Basalt documents | RTX 50 (Blackwell) only; verified on official v0.7.1, and Plinth locks no version — another version or a build of your own imports and starts the same way |

0.2.2 can also run a native `.ninfer` model with an NInfer build you already have. Plinth uses that folder in place and does not download NInfer.

## Which engine Plinth recommends

The order is a table of the card's class, and an engine's own answer takes its row out when it has no route for the model at all. `--engine` always wins over this order.

| Card | Order |
| --- | --- |
| RTX 50 (Blackwell), plain GGUF | PolyStrata → Strata → Basalt → llama.cpp |
| RTX 50, a native Basalt pack | Basalt |
| RTX 30 / 40 (Ampere, Ada) | PolyStrata → Strata → llama.cpp |
| RTX 20 / GTX 16 (Turing) | Strata → PolyStrata → llama.cpp |
| GTX 10 / V100 (Pascal, Volta), or a driver older than CUDA 13's floor | Strata (CUDA 12) → llama.cpp (PolyStrata is listed with "no package") |
| AMD RDNA 3, RDNA 4 and Strix Halo | Strata → PolyStrata → llama.cpp |
| AMD RDNA 2 (RX 6000) | llama.cpp → Strata → PolyStrata |
| AMD RDNA 1 (RX 5000) | PolyStrata → llama.cpp (Strata is listed with "no package") |
| Intel Arc Battlemage G31 | Strata (SYCL) → llama.cpp; other Arc cards lead with llama.cpp |
| No supported card, or the processor alone | llama.cpp |

When Basalt is the only specialist that can take a GGUF, llama.cpp comes first and Basalt stays available for a conversion. The authoritative table is in [`crates/plinth-engines/README.md`](../crates/plinth-engines/README.md).

## What was tested

Only one RTX 5070 Ti 16 GB was tested for real, with Qwen4-35B-A3B from the SC117 file set. The AMD, Intel and CUDA 12 packages were downloaded, checked and unpacked here but never run on those cards, and the UI says so on every model card. Another model is offered with a warning, the engine decides, and its own error is shown if it cannot start.

## Conversions, memory and context

A GGUF on Basalt is converted first: about 37 GB. A Strata conversion is about 25 GB and about 60 minutes. Both ask before they start. PolyStrata maps about 11.5 GB into RAM. These and the two-card Strata context are explained under [requirements and known limits](install.md#requirements-and-known-limits).

## Updates

Each engine updates with one click after a start-up test. If the test fails, the old build stays in use, and any build can be rolled back.

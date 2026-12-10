# Strata 0.1.77's GGUF route really splits: the probe, and the 2× RTX 4080 SUPER re-run

Read-only probe and one acceptance start, 2026-12-11 on the 2 × RTX 4080 SUPER host (driver 617.42, 137.3 GB RAM).
Code: branch `fix/strata-layer-split-probe`, commit `9ab580a` on main `f37fc91`; release CLI `plinth 0.1.7`,
sha256 `49ef2bba2baf2386f14af4c74585109d8f7ad4f0fd7ceeb26e58bc382d382c01`.
Data root `G:\Plinth-accept` (library `G:\Plinth-accept\lib`), Strata build `0.1.77-cuda13`
(`strata.exe` 243,638,272 B, `BUILD.json` commit `84b1e8307f54`), model
`F:\Models\Qwen4-35B-A3B-abliterated-UD-Q4_K_XL\…-00001-of-00002.gguf`.
Raw files: `G:\Plinth-accept\evidence\eff2-strata-gpu01\` (`ready.json`, `starting.json`, `strata-run.json`,
`strata.log`, `engine-split-lines.txt`, `gpu-*.csv`, `chat-1..3.json`, `plan-before-start.json`,
`plan-after-start.json`, `probe-layer-split-*.txt`, `stop.json`).

## 1. What the build itself answers (the probe, no model, no server)

```
> strata.exe --serve --layer-split bogus
strata generate: --layer-split K[,K2..]|auto needs --serve, rising K from 2, and one distinct GPU per K in
--split-device (1..1; or 0 with one K: the same GPU). K is the FIRST LAYER of each later GPU, not a count of
layers per card: "24,36,42" for 4 GPUs, not "24,12,6,6" (got "bogus")
exit 2

> strata.exe --serve --layer-split auto --expert-profile Z:\nope\profile.bin
strata generate: layer split across 2 GPUs: CUDA0, then CUDA1 (split auto)
strata generate: --ple-gguf is required; --no-ple explicitly enables a diagnostic ablation
exit 2
```

No model is opened and no server starts: both stop in argument validation. The grammar line lists `auto`, so it is the
yes Plinth's probe reads; `unknown argument: --layer-split` (a build without the flag) is the no; anything else,
including an `unknown argument: --serve` from an older build, is unknown. The answer is cached per build as
`plinth-gpu-split-<exe>.json` beside the build, like the `--help` answer.

## 2. The preview before the start names the probe, and only one card

`plinth run … --engine strata --devices 0,1 --dry-run --json` (no answer written down yet), `plan-before-start.json`:

* `would_probe`: "a real start runs `…\0.1.77-cuda13\strata.exe --serve --layer-split bogus` (a fraction of a
  second, no model and no server) to learn whether this build takes `--layer-split auto`, which its `--help` never
  prints; …"
* note: the 0.1.7 finding ("a real launch with `--gpu 0,1` loaded on card 0 alone"), one card, and the context sized
  from it — because nothing has asked the build yet.

## 3. The run: `--devices 0,1` is now a real two-card split

`plinth run … --engine strata --devices 0,1 --json`, three chats through the gateway, then `plinth stop`.
`ready.json` note: "The model is spread over 2 cards (… + …), with `--layer-split auto`: the build accepts it
although its `--help` never prints it (Plinth asked the build), and the cards are bound with
CUDA_VISIBLE_DEVICES/CUDA_DEVICE_ORDER so the engine sees exactly them."

The engine's own argv (`strata.log`, line 2) — note both card flags and the pair-sized context:

```
strata.exe --serve --pack …\derived\strata\gguf-7b45a5336cc90e5b\pack
  --native …\trunk40.gguf --native-dense-gguf …\trunk40.gguf
  --ple-gguf …-00002-of-00002.gguf --expert-profile …\expert-profile.bin
  --expert-cache auto --spec 2 --max-context 563456
  --layer-split auto --gpu 0,1 --kv int8 --vram-reserve-mib 1280 --pool-workers 0 …
```

`strata-run.json` carries the owner's own keys as well: `"gpu": [0, 1]`, `"layer_split": "auto"`, with the same
`--layer-split auto --gpu 0,1` in `"args"` (one answer, not two: the control server adds the flag only when the
arguments do not carry it).

The engine's log, in its own words (`engine-split-lines.txt`):

```
strata generate: layer split across 2 GPUs: CUDA0, then CUDA1 (split auto)
strata generate: layer split auto: K=20 - predicted 14.2 ms per decode window; the caches hold 10240 of 10240
                 profiled pairs (~100.0% of the routed mass), best of 38 placements
strata generate: layer split: CUDA0 keeps only its own layers' dense weights (2.10 GiB in all): CUDA0 0-19
strata generate: layer split: CUDA1 holds its weights, session [20, 40) and the head; 25.30 GiB free
strata serve: layer split: layers 0-19 (CUDA0), 20-39 (CUDA1), one hand-off per window
strata serve: 16137 MiB of VRAM free with everything loaded
strata serve: CUDA1: 14171 MiB of VRAM free with everything loaded
```

Per-GPU samples (`gpu-samples.csv`, every 0.4 s, 116 samples per card; baseline `gpu-baseline.csv`):

| | GPU0 | GPU1 |
|---|---|---|
| baseline | 2061 MiB | 3204 MiB (:8081 embedding server, left alone) |
| peak while serving | **17534 MiB** / 32760 | **20643 MiB** / 32760 |
| peak utilisation | 41 % | 97 % |
| after `plinth stop` | 2061 MiB | 3204 MiB |

Both cards carry the model (GPU0 layers 0-19, GPU1 layers 20-39 plus the head), unlike the 0.1.7 acceptance where
`--gpu 0,1` peaked at 26016 MiB on card 0 and left card 1 at its 3204 MiB baseline. Three chats answered
(`chat-1..3.json`, e.g. prompt 244 tok/s, 14 tokens predicted in 88.2 ms ≈ 159 tok/s); `stop.json` is a clean
shutdown, 4.3 s.

## 4. The preview after the start is the launch

`plan-after-start.json` shows `would_probe: []`, the two-card note, the same `"gpu": [0, 1]`, `"layer_split":
"auto"`, and the same `--layer-split auto --gpu 0,1` in the previewed run config (`--max-context 563968` there,
from the free video memory at that moment). The one-card note of the 0.1.7 finding is gone because the build's own
answer is now written down.

## 5. What this run also found: the context is past the model's trained window

The pair's free memory sizes `--max-context 563456`, and the engine warns:

```
strata generate: WARNING: --max-context 563456 is past the model's trained context of 262144 and no rope scaling
is active: positions past it rotate by angles the model never saw, and it can lose track there. To extend the
context: --rope-scaling yarn --rope-scale 2.15 (what setup writes above 262144)
```

The GGUF itself declares `qwen4exp.context_length = 1048576`, which is what Plinth caps at, while the engine treats
262144 as the trained window unless rope scaling is passed. The pair really holds the figure (the engine loaded and
served it), so the context is no longer the one-card floor this change set out to fix; keeping it inside the trained
window (or passing `--rope-scaling yarn --rope-scale 2.15`) is a separate Strata follow-up, not part of this change.

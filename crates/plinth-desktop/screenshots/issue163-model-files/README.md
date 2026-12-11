# Issue #163 — one model folder, several files; switch while running; MTP Auto / Off

Walked through the real interface with `tools/proof-163-model-files.mjs`, in zh-CN and en. The screenshots here are
that proof's output; its checks print PASS/FAIL: 24 of 24 on the real backend, 22 of 22 on the demo backend.

Two runs share the walkthrough, because each backend proves the part only it can:

- **`real/`** — the real backend: a folder with two quants, an MTP draft layer and a vision projector is imported as
  **one** library row; the file picker names each file's role, size and quantization; the choice becomes the current
  model; Parameters shows `Speculative decoding: Auto / Off` for llama.cpp, and the launch command carries
  `-md "<MTP file>" --spec-type draft-mtp` on Auto and neither on Off.
- **`mock/`** — the demo backend, which can start and switch without a real engine: the row of a running model offers
  **Switch to this**; the picker says the running model is stopped first; choosing the other quant calls the same
  `instance_switch` command and ends with `state: "running", file: "Qwen3-8B-Q8_0.gguf"`.

| Screenshot | What it shows |
|---|---|
| `01-library-row` | One row for `Qwen3-8B`, with each file and its role: model file, model file, MTP draft layer, vision projector; `2 files`; only the model's bytes in the size |
| `02-file-picker` (real) | The picker: `Q4_K_M` and `Q8_0` are the choices; the MTP draft layer and the vision projector are listed under "Attached to this model" |
| `02-file-picker` (mock) / `03-library-running` / `04-switch-picker` / `05-after-switch` | The explicit switch: running row, "Switch to this", picker with the stop note, and the model running from the chosen file |
| `03-parameters-mtp-auto` / `04-parameters-mtp-off` | Parameters' Auto / Off control, with the MTP file in the command on Auto and absent on Off |

## Run it

```sh
# real backend (local grouping, file choice, Parameters)
cargo build -p plinth-desktop --features custom-protocol
cp target/debug/plinth-desktop.exe target/debug/plinth-desktop-real.exe
cd crates/plinth-desktop
PLINTH_PLAYWRIGHT_FROM=<a package.json next to playwright-core> PLINTH_BACKEND=real \
  PLINTH_EXE=../../target/debug/plinth-desktop-real.exe node tools/proof-163-model-files.mjs

# demo backend (switch while running)
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
cd crates/plinth-desktop
PLINTH_PLAYWRIGHT_FROM=<a package.json next to playwright-core> PLINTH_BACKEND=mock node tools/proof-163-model-files.mjs
```

The script uses a throw-away data dir and library under `PLINTH_PROOF_DIR` (default `<work>/tmp`); nothing of the
owner's `%APPDATA%\Plinth` or model folders is read or written.

## Tests

- `node --test tools/test-model-files.mjs` — grouping/roles, split shards as one entry, the picker, the remembered
  choice, the switch call, the busy refusal, MTP Auto / Off, and no sidecar as a model choice.
- `cargo test -p plinth-core --lib native` — a GGUF draft, projector and PLE table are companions; quants and shards
  are the model.
- `cargo test -p plinth-runtime --lib library::import` — a folder with a model, an `MTP/` subfolder, an `*-MTP.gguf`
  sibling and a projector is one candidate; companions alone hold no model.
- `cargo test -p plinth-engines --lib draft modelmeta` — the draft layer is paired from the model's folder (and
  `MTP/`), Auto pairs it, Off never does, and a family without one starts cleanly.
- `cargo test -p plinth-desktop --lib real::engine::tests::a_switch` — the switch state machine: stop a live engine,
  start a free page, busy while starting/stopping, an error page starts without a stop.

# Issue #53: the context length gets a numeric field above its slider

Screenshots from the real app in Chinese and dark, driven by `crates/plinth-desktop/tools/shoot-layout.mjs` (mock
backend, throwaway data folder):

```powershell
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
cd crates/plinth-desktop
node tools/shoot-layout.mjs <outDir> --lang zh-CN
```

The app's window is 1280x800 CSS pixels. Display scaling changes how much desktop those pixels get, not the CSS
pixels themselves: a 1280x800 window at 150% needs a 1920x1200 desktop, and at 200% a 1440x800 desktop leaves the app's
own minimum, 720x400 (`crates/plinth-desktop/src/window_fit.rs`). The last two files set exactly those CSS viewports,
the same way `docs/evidence/issue-23` sets the ones 150% and 200% leave at 1080p.

| File | What it shows |
| --- | --- |
| `01-context-field-zh-CN-dark.png` | The new pair at 1280x800 (100%): the typed field above the slider, one label, the unit beside the number. Both controls carry the model's ceiling from `--max-context` and the same 1024-token step. |
| `02-parameters-page-zh-CN-dark.png` | The same field in place on Workbench › Parameters, beside the layer slider, with the estimate and the launch command it feeds. |
| `03-context-field-zh-CN-dark-150.png` | The pair at 853x533 CSS pixels, what a 1280x800 window leaves on a 150% display. |
| `04-context-field-zh-CN-dark-200.png` | The pair at 720x400, the app's window minimum and what a 1440x800 desktop leaves at 200%. |

The row audit the same script runs (`AUDIT ctx-field-100/150/200`) reports no uneven row and no cut-off or wrapped label
at any of the three sizes; the only row it reports in the whole run is the help/feedback column, which this change does
not touch. The number itself — clamping to the model's trained length, the slider's step, out-of-range and non-numeric
input, and a profile's value surviving save and load — is covered by `node --test tools/test-context-input.mjs`.

Not proven here: the mock backend has no model library, so the saved parameter profiles and the model-file options could
not be exercised in the app for this shot (their storage is tested in Rust: `cargo test -p plinth-engines --lib`), and
the screenshots show the mock catalogue rather than a real model's trained length. The viewports emulate what a scaling
factor leaves in CSS pixels; they do not change the device pixel ratio, so a WebView2-only rendering difference at 150%
or 200% would not appear.

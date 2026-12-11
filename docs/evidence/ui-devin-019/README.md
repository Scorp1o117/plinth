# 0.1.9 UI: model servers / model library, persistent downloads entry and `#/downloads`

Evidence for the production landing of the owner-approved UI_018 prototype direction (`devin/ui-018-prototype-params`,
`e18e5cc`) on the 0.1.9 `main` shell. The prototype itself and its implementation map live in
`docs/ui-018-implementation-breakdown.md`; this folder holds the render proofs of the shipped screens.

Produced with:

```sh
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
node tools/shoot-devin-019.mjs        # from crates/plinth-desktop
```

## What the shots show

| File | Screen | What to look at |
|---|---|---|
| `models-1600x900-zh.png`, `models-860x900-zh.png` | 模型 · 我的模型 | `模型服务器` (the running instance only) above `模型库` (the files on disk), the selected object's context on the right (state, size, location, source, running file, files and components), and `启动参数` on the server card, on every library row and in the context panel. `发现模型` stays its own tab. |
| `downloads-active-1600x900-zh.png`, `downloads-active-860x900-zh.png` | `#/downloads` · 进行中 | The top-bar `下载` entry carries the count (`1`) and one aggregate bar over a total the backend really reported; the row shows the phase (下载中), the file, bytes, speed, ETA and its own pause / cancel / details. `最近记录` is empty and says why. |
| `downloads-recent-1600x900-zh.png`, `downloads-recent-860x900-zh.png` | `#/downloads` · 最近记录 | Four ended records: done (with 打开模型), cancelled (keeps the partial file, 继续下载), start-up failed (下载已完成 + 启动失败 with the start-up reason, 重试启动 and the in-use guard) and the failed download below. 清除历史 is the only record-removing action. |
| `downloads-failure-1600x900-zh.png`, `downloads-failure-860x900-zh.png` | `#/downloads` · failure rows | The failed download keeps its reason (source, last endpoint, the bytes already on disk) and offers 重试, which goes back through Prepare so the partial file is reused. A start-up failure is never worded as a download failure. |
| `entry-points-1600x900-zh.png`, `entry-points-860x900-zh.png` | one launch-parameter entry point | Clicking `启动参数` on a library row lands on the existing shared surface `#/prepare/config` with that model selected (Qwen3.8-27B Heretic · Q4_K_M · llama.cpp) and says it is the one page the library, a running server and Prepare all open. The mock backend has no `hub_call` command, so the page shows its quiet "run options are unavailable right now" line under the controls. |

Every screen was rendered by the real UI modules from the real state objects; nothing in the page is text baked into a
screenshot.

## Fixtures (what is seeded, and why)

The demo backend's library is empty, so `tools/shoot-devin-019.mjs` seeds the same state the app fills from Rust:

- three library rows (Qwen4-35B-A3B with two shards + an MTP draft head, an imported Heretic 27B, a vision 12B with its
  mmproj) and their hub cards;
- one running instance (`S.instance`) for the server card;
- one prepare run (`S.run`: 62% of 3.90 GB, 38.2 MB/s, ETA 72 s, ModelScope) whose shape is what `task://progress`
  folds into `S.run`;
- four ended runs recorded through `js/downloadreg.js` — the same code path the app uses when a run ends.

Commands exercised by the shots are the app's own (`download_pause` / `download_cancel` are the backend's commands; the
history is read from the registry; the parameter entry is part of the UI modules).

## Checks that accompany this evidence

- `node --test tools/test-*.mjs` — 267 tests, including `test-downloads.mjs` (the entry mapping, the ended-run registry,
  the duplicate rule, and the fact that no total is invented) and the extended `test-routes.mjs` (the downloads route,
  deep links, every parameter entry point).
- `node tools/check-i18n.mjs` — both catalogs, every key the new pages ask for.
- `node tools/check-routes.mjs` and `node tools/check-routes.mjs --lang en` — 60 checks each: the eight rail entries, every
  old address, `#/downloads` (and `#/downloads/active` canonicalizing), the persistent entry (count, bar, `aria-current`),
  the model page's server/library split with the selected-object context, a repeated download landing on the row that is
  already going, and no console errors.
- `node tools/check-shell-motion.mjs` — rail travel, direction, dialog focus and reduced motion still hold after the new
  view.
- `node tools/shoot-devin-019.mjs` audits each shot with `tools/layout-audit.mjs` (`AUDIT` and the English `FIT`): no
  uneven card rows, no label wraps or cut-off text on the new screens.

The only `FIT` finding at 860x900 is the top-bar status pill wrapping when a long model name, its port and an active
prepare run are all in it (`服务已连接 · 运行中 · Qwen4-35B-A3B · :17870 · 正在准备`). That pill and its string are unchanged
from `main` (`renderStatus` in `js/main.js`); this change neither lengthens nor shortens it, and it is recorded here rather
than hidden.

## What still needs backend work (not done here)

1. **A real recent-records registry.** Ended tasks are kept in the window's local storage (`js/downloadreg.js`, capped at
   40). The backend still forgets a task when it ends, and `task_active` still covers only prepare/download runs (engine
   installs, MTP upgrades and library moves are absent). A backend registry with `recoverable` per entry is the honest home
   for this; the page's row states already match the shape the breakdown proposes.
2. **Deleting a row's partial file.** `删除磁盘文件` / checkpoint cleanup has no backend command. It is deliberately not
   faked: the failure and cancelled rows keep the file and offer a retry that reuses it.
3. **Retrying a dead task from the page.** `prepare_run` needs a plan id, and a task that ended has none the page can
   re-use, so `重试` / `继续下载` selects the model and opens Prepare, which re-plans and reuses the partial file. A
   one-click row retry needs a backend command.
4. **Six-stage progress as separate facts.** Engine install, verify, import and API validation are still partly folded into
   the download step's phase by the backend. The rows show exactly the phases that arrive (`queued`, `connecting`,
   `downloading`, `verifying`, `importing`, `retrying`, `paused`), never a made-up stage.
5. **The complete parameter editor and the per-model JSON** (`params/<model-id>.launch.json`) are the parameter-editor
   work's own branch; this change only normalises the entry points onto `#/prepare/config`, which is where that editor
   lands. No second parameter page and no model-level parameter route are introduced here.

## Deliberate exclusions (v1 of the breakdown)

Global download queue and priority, engine installs, app updates, MTP upgrades, library moves and a unified task centre are
not part of this page. The page says so in its own scope chips. `下载` is not a rail object: it is the persistent top-bar
entry onto the model-file tasks, and the rail keeps its eight object entries.

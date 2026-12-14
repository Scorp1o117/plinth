# #289's demo backend: the target folder's free space, the prepare page's copy of a saved location, and the start's refusal

This record covers the #289 space proof on the demo backend; the product code and tests it describes are part of this change.

This record covers two passes on one branch. The first pass (HEAD `45e994c`) fixed the demo's made-up free figure and
the page's stale copy of the saved location. The second pass (this record's commit) answered the earlier record's
`71`/`75` runtime figures, pinned the real start's `plan_root_gone` conditions, and gave the demo start the same refusal
the real backend already had: a run into a folder whose disk is not there is no longer walked to "done". Nothing in
the real backend's policy changed; the earlier sections below are the first pass, and section 4 is the second.

| | |
|---|---|
| worktree | `combo-motion-289-345` |
| base | `2863ea3` (`local/combo-motion-289-345`) |
| branch | `local/proof-289-space`; first pass `2863ea3` + `d1d6214` + `45e994c`, then this pass's commits |
| build | `cargo build --locked -p plinth-desktop --features "custom-protocol mock-backend"` (demo); the real backend as its own unit tests |
| drivers | the real WebView2 window through `tools/drive.mjs` (Node 24.16.0, playwright-core 1.65.x, read-only from another worktree's `design/mockups`), and `proof-289-space.mjs`; Rust tests on Windows and in `Plinth-Linux` (Ubuntu 24.04) |
| what ran | six throw-away profiles in this pass (three for the red proof, three for the green), beside the earlier pass's three, temporary library folders, the demo backend; the real backend only as its own unit tests on temporary folders |

No engine was started, no package was fetched, no GPU was used, no network service was asked, no real library,
profile, setting or credential was read or written. Every listener the runs open is loopback (the demo gateway and
the WebView2 debug port); ports were ephemeral, the profiles and their WebView2 folders were throw-away.

## What the brief asked, and what was found

The earlier pass recorded two things in `native-proof-345.md` and left them there: the demo's `prepare_plan` answers a
volume figure "by the root's first letter and `100.0` for a letter it cannot find", and the prepare page's location
handler saves the chosen folder but does not take the returned settings into the page's copy, so
`S.settings.library_root` keeps the earlier value. This pass observed both on the real build, fixed the first and the
second minimally, and proved each red before green.

### 1. The demo claimed 100.0 GB for a disk that is not there (red, then fixed)

On this machine the demo lists C:, D:, E:, F:, G: and I:. A profile whose settings name `H:\Plinth` (the spelling a
person's settings keep for a disk that is not plugged in) is opened by the app like any earlier-chosen folder: the
location list shows it as the selected `当前位置` row above the proposals, and the page asks the backend for the plan
of that folder. The red build answered:

```
the plan: free_gb 100; the page's own stat "H 盘剩余 100 GB"; disk_needed 0.5600390625 GB; ok true; problems 0
FAIL the plan for a folder on a disk that is not there reports the free space as unknown, never a made-up 100.0 GB
```

That is the fabrication: nobody measured H:, the number is the literal `100.0` in the demo's rule, and the plan is
`ok`, so the page offers to prepare and start on a disk that cannot hold the files. The real backend's rule
(`real::hw::free_bytes_for`) answers `null` there, and the same page shows the figure as `未知` (that path is what
`the_location_list_and_the_plan_are_one_reading_of_the_proposed_folder` and `unknowns_and_estimates_are_advisory`
pin on temporary folders).

The fix is the real rule on the demo's own volume list, not a second rule of its own (`mock::library_free_gb`):

- the folder is read where it actually is — `plinth_runtime::library::free_bytes_at`, i.e. the folder or its nearest
  existing parent, since a library folder is made on its first write;
- Windows keeps the volume's own figure as the fallback when the folder itself cannot be measured, exactly as the
  real profile does (the demo's `mock::volumes` is the demo's profile);
- a disk that is not there is `None`: the plan carries `free_gb: null`, adds no `plan_disk_low` problem (nothing was
  measured, so nothing is claimed about space), and the page draws `未知`.

The Logs page's simulated failure is an explicit demo fixture and stays one: `mock::plan_free_gb(root, "space")`
answers `2.0` GB before any measurement, and a test pins it. The Rust test that was red before the fix:

```
cargo test -p plinth-desktop --lib --features mock-backend -- mock::tests
test a_folder_on_a_disk_that_is_not_there_is_unknown_never_a_hundred_gb ... FAILED
assertion `left == right` failed: a disk that is not there has no free space to report: H:\Plinth   (left: Some(100.0))
```

After the fix the same test passes, beside `the_free_space_a_plan_reports_is_the_folders_own_reading` (the plan's
figure is the folder's own reading, 1 % or 64 MB) and `the_demos_space_failure_fixture_keeps_its_two_gb`.

### 2. `S.settings.library_root` did have a reproducible effect (red, then fixed)

The earlier pass recorded the stale page copy as "an observation, not a regression". It is reproducible. Choosing
another location through the list (I: → E:, both proposals, nothing started) saves E: in the backend, and the list,
the plan and the run request all name E:\Plinth — but the page's own copy stayed on I:\Plinth, and the storage card on
Models > Downloaded read that copy:

```
RED    backend E:\Plinth; list E:\Plinth; plan E:\Plinth; page copy S.settings.library_root I:\Plinth
RED    the storage card: the library is marked on ["I:"]; its line "模型库位置：I:\Plinth…"
GREEN  the storage card: the library is marked on ["E:"]; its line "模型库位置：E:\Plinth…"
```

So the person who just chose a folder saw another disk marked "the model repository is here" and another folder named
as the location, on the very next screen. The same copy is what the cross-library checks read (a download row's
library, the task binding after a reload), so the disagreement was not only cosmetic.

The handler now takes the saved answer as the page's copy — the one line every other settings handler in the UI
already uses:

```js
P.root = e.target.value;
S.settings = await api.setSettings({ library_root: P.root });
render();
```

`P.root` (unchanged) is what the list, the next plan and the run request read, so those were, and remain, the chosen
folder.

Taking that answer exposed a second, demo-only gap: `settings_set` answered less than `settings_get` (no
`library_roots_info`, no `library_move` slot), while the real backend answers a patch with `get(app)`. The
intermediate run (the handler fixed, the demo answer not) shows it plainly — the page copy loses the roots:

```
16 passed, 1 failed: ...and the page copy still carries the storage-card roots  -- roots []
```

So the demo's save now answers what its read answers (`settings_view`; `settings_set` = patch, store, view), and a
Rust test pins that the answer carries the four computed fields and marks the saved folder active. The
`test-library-location.mjs` handler tests were red before the handler change:

```
9 passed, 1 failed: choosing another folder saves it and makes the saved answer the page's copy of the settings
AssertionError: the page's copy names the folder the backend saved: actual 'I:\Plinth', expected 'E:\Plinth'
```

### 3. The list, the plan, the run request and the page after leaving it, on a temporary folder

The same proof seeds a throw-away library folder under the workspace `tmp` (a folder chosen earlier, so the list
shows it as the current location) and drives the actual commands — `prepare_plan`, the plan's download-only run
(`prepare_run`), `task_active` — then leaves the page for Models > Downloaded and comes back:

```
the folder: <work>\tmp\lib-289-space; the plan: <work>\tmp\lib-289-space, free 71.93 GB;
  the backend's active entry {"path":"<work>\tmp\lib-289-space","free_bytes":71932661760}
ok   the plan is made for the temporary folder and the plan's figure is the backend's own reading of it (1% or 64 MB)
ok   the run request carries the folder the plan was made for, in the page and in the backend
ok   after leaving the page for Models and the storage card, the page copy still names the temporary folder and its disk
ok   back on the prepare page, the list and the plan still name the temporary folder, and so does the backend
```

Nothing writes: the demo's run registers a library row and writes no files, so the temporary folder stays empty;
it was created for the fixture and removed with the profile.

### 4. The start into a folder on a disk that is not there (this pass, red then fixed)

The earlier record left one behaviour open: "a run started into a folder whose disk is not there still proceeds in the
demo (no files are written and the demo 'completes'); the real backend refuses it with `plan_root_gone` before
anything runs." The demo that started it is still here (`b787f048…`, the first pass's final build), and the extended
proof starts it the way the page's Download only button does:

```
the plan: free_gb null; the page's own stat "H 盘剩余 未知"; ok true; problems 0
the start: run {"task_id":"task-3",...}; tasks [{"task_id":"task-3","library_root":"H:\\Plinth"}]
the run ended: {"finished":true,"cancelled":false}
FAIL ...and the start is refused, not walked to "done" on a disk that is not there
```

So the demo registered a task for `H:\Plinth`, `task_active` held it with that folder, and the run finished 100 %:
the false success. The real backend's `spawn_run` had always refused the same plan with `plan_root_gone` before
registering a task. The demo now asks the same question of its simulated disks: `mock::root_usable(root)` is true when
the folder exists, or when the disk that holds it is there (a folder made on its first write is not a refusal, and the
demo's proposals are not made), and false when the disk is not there; free space is never consulted. `spawn_prepare`
returns the real refusal's code before it registers a task:

```json
{"code":"plan_root_gone","params":{"path":"H:\\Plinth"}}
```

On the new build (`1abc036f…`) the same proof passes 20/20: the button's command answers `plan_root_gone` with the
folder, `task_active` is empty, the page shows the wording instead of starting, and the temporary-folder run in case B
still starts (task-3, the temporary root). The demo's fixtures are untouched: the Logs page's `space` still answers
2.0 GB before any measurement, the volume list is still the machine's disks, and the location list's proposals still
start whether or not their `Plinth` folder has been made. A Rust test pins those, including `root_usable` for a folder
on an existing disk that has not been made yet and the 2 GB fixture beside it.

The demo writes no files, so its guard asks "is the disk there", not the real `is_dir()` alone: a folder that a real
library would make when it is chosen is still a usable demo path, and an unknown figure is still not a refusal. That
is the exact boundary the brief named: no refusal for unknown space or for a folder not created yet, refusal only for
the disk that is gone.

## The real backend's half, and what was not driven

The proof above runs the demo backend (the release build has no demo commands, and the real battery needs a hub card
or a real imported model, i.e. network or a real library — neither is allowed here). The real backend's half of the
same questions is verified by its own rule and by the code paths that carry the location:

- the rule: `real::hw::free_bytes_for` on temporary folders, Windows and Linux — 4 + 12 tests pass on both, including
  a file where the library would go, a folder not made yet, `/dev/shm` on Linux, and the Windows fallback;
- the plan: `prepare::plan` takes `req.library_root` (the page passes `P.root`/the plan's root) and stores it in
  `PlanRec.library_root`; `spawn_run` starts from the plan record's folder, refuses a plan whose folder is gone
  (`PlanRootGone`) and points the active library at the plan's folder when they differ;
- the settings: the real `settings_set` answers `get(app)`, i.e. the same object a read answers, which is what the
  page's copy now takes;
- the list's figure and the plan's figure are one rule — the two #289 tests above say so, and pass.

**The exact condition of `plan_root_gone`, and the earlier 71/75 (this pass).** The earlier record's "runtime 71/75"
was two platforms' counts, not failures: its own runs were Windows `71 passed, 0 failed` (146 s) and WSL Linux `75
passed, 0 failed` (102 s), and this pass reran both: `71 passed, 0 failed, 162 filtered` (125.24 s) on Windows and
`75 passed, 0 failed, 159 filtered` (91.33 s) on WSL. The four Windows-absent tests are the platform-only ones —
`the_unix_default_library_is_the_persons_own_folder_not_the_filesystem_root`,
`the_default_library_folder_is_writable`, `a_read_only_source_folder_imports_without_being_written_to` (`#[cfg(unix)]`)
and `a_second_real_volume_is_not_answered_with_the_root_volume` (`#[cfg(target_os = "linux")]`); 71 + 4 = 75.

The start's condition is now one function, `check_plan_root`: exactly `plan.library_root.is_dir()`, called before
`register_task` and before any write. Free space is not asked there (the plan's own check only refuses a figure it
measured; an unknown figure adds no problem). An isolated real-backend test (`real::prepare::tests::
a_start_refuses_only_a_folder_that_is_gone_and_a_new_location_recovers`, 22 real tests pass on Windows and Linux)
verifies on temporary data: choosing `H:\` (a letter this machine does not have) is refused by `settings::set` and
leaves the library in use unchanged; a new nested subfolder is made by the choice and its start passes with the plan's
`free_gb: null`; the folder removed between plan and start gives `plan_root_gone` with its path and leaves `tasks`
empty; a second location chosen and made passes again (recovery). **Not driven:** `spawn_run` itself takes a Wry
`tauri::AppHandle` and, past this check, registers a task and starts the run (engine build/download, i.e. network and
an engine), so the window + real-backend start was not exercised. The refusal is the same function; what is pinned is
the real command's check on temporary folders, not a real GUI run.

**Not driven, and changed only in the demo:** the demo start now refuses a folder whose disk is not there with the
real `plan_root_gone`, as section 4 shows; the real backend's policy is unchanged (the existing `is_dir` refusal moved
into `check_plan_root` and `spawn_run` calls it exactly as before). No real run, engine, download, library or
setting was touched.

Also not covered: the guide / first-run path, the real backend's window flow, any engine, any download, the real
release build; the demo's virtual drives beyond the six this machine has; a second machine. The storage card's free
figures are real measurements of this machine's disks; the model, its needs and the hardware are the demo's fixtures.

## Red and green, side by side

First pass:

| what | red build (`871768f6…`) | final build (`b787f048…`) |
|---|---|---|
| `H:\Plinth` plan's free figure | `100` GB, page `H 盘剩余 100 GB`, ok | `null`, page `H 盘剩余 未知`, ok, no problem |
| choosing I: → E:, page copy | `I:\Plinth` (list/plan/backend `E:\Plinth`) | `E:\Plinth` |
| storage card after that | marks I:, names `I:\Plinth` | marks E:, names `E:\Plinth` |
| `proof-289-space.mjs` | 13 passed, 4 failed | 17 passed, 0 failed |

Second pass (the start into `H:\Plinth`):

| what | red build (`b787f048…`, the first pass's final) | final build (`1abc036f…`) |
|---|---|---|
| Download only on the `H:\Plinth` plan | started task-3, `task_active` held `H:\Plinth`, run finished | `plan_root_gone` with the folder, `tasks` empty, page wording |
| the temporary-folder run | started, its root in the page and backend | started, its root in the page and backend |
| `proof-289-space.mjs` | 17 passed, 1 failed | 20 passed, 0 failed |

## Files

- `crates/plinth-desktop/tools/proof-289-space.mjs` — the native proof as run (three throw-away profiles, no page
  stub; `PLINTH_EXE` picks the build, `OUT` the screenshot folder). The A case now also starts the plan the same way
  the page's button does, and asks for the coded refusal.
- `crates/plinth-desktop/screenshots/proof-289-space/red/` — the first pass's proof log on the red build (the plan
  with `100 GB`, the storage card and the saved location); its screenshots are withheld because they showed folder
  paths.
- `crates/plinth-desktop/screenshots/proof-289-space/final/` — the first pass's proof log on its final build (the
  plan with `未知`, the temporary folder's plan, its run, its storage card and the saved location); its screenshots
  are withheld for the same reason.
- `crates/plinth-desktop/screenshots/proof-289-space/intermediate/ui-fix.txt` — the handler fixed, the demo's save
  answer not: the page copy loses its roots (the red for that second change).
- `crates/plinth-desktop/screenshots/proof-289-space/red-start/` — the second pass's red proof log (the Download only
  run on the missing-disk folder); its screenshot is withheld because it showed the folder path.
- `crates/plinth-desktop/screenshots/proof-289-space/final-start/` — the second pass's green proof log (the refused
  start with the page's wording); its screenshot is withheld for the same reason.
- `crates/plinth-desktop/screenshots/proof-289-space/tests/` — the first pass's red/green tails of the Rust and node
  tests (`checks.txt`); and this pass's `checks-start.txt`, the runtime/desktop/mock/node tails and the two proof
  logs' companions (`start-*.txt`), every command and its result.

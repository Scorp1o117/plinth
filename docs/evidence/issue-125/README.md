# Issue #125: where the model library lives

Screenshots from the mock backend, Chinese and dark, driven by `crates/plinth-desktop/tools/shoot-storage-125.mjs`:

```powershell
cargo build -p plinth-desktop --features "custom-protocol mock-backend"
cd crates/plinth-desktop
node tools/shoot-storage-125.mjs
```

The script makes a demo library root and a nested one (the arbitrary folder issue #126 asks for), adds the nested one
through the same command the card's "Add a folder" button uses, makes it the library by only changing the path, and
removes both again at the end. The paths in the pictures are those demo folders, not folders of the machine the shot was
made on: this is a Settings screen, and the pictures stay free of a real path or address.

| File | What it shows |
| --- | --- |
| `01-storage-card-zh-CN-dark.png` | Settings › Storage: the library folder in use with its free space and "Open folder", the known folders (the old one, still listed and still usable, and the active nested one), "Add a folder", and the note that the settings folder is a different thing: `PLINTH_DATA_DIR` moves that one, not this page. |
| `02-two-choices-zh-CN-dark.png` | The two explicit choices when the active root changes: "Only change the path" (no file moves, no file is deleted, the old folder stays a known folder) and "Move the models", with the numbers of the move it would do and what happens on each disk or when it fails. |

A move is refused, and the dialog says why, in three cases the pictures do not have to show because the demo library is
clean: a download, conversion, install or engine update is still writing into the library (the refusal names the task
ids); an unfinished `.part` download is under `downloads/` (the refusal names the files); or a model imported from another
volume references files outside the root (the refusal names the models and the files that stay where they are, because a
move does not take them and the library would keep needing the old folder). "Only change the path" is never refused for
these: it moves nothing. The old folder stays in the known list after a move, and the card says so; Plinth never deletes it.

The mock backend's move does not copy files: the copy itself, the check of every file, the free-space refusal, the
rollback of an interrupted copy, the unfinished-download and outside-files refusals and the swap of the active root are
covered in Rust (`cargo test -p plinth-runtime --lib library::`, `settings::`), including a copy forced across two folders
on one volume the way two disks would behave, and a guard that a download registered during a move waits for it. The
desktop gate (an active task, an engine update or an import refuses a move, and a move refuses new ones) is covered by
`cargo test -p plinth-desktop --lib real::state::gate_tests`. A real second disk was not available here, so the Windows
cross-volume copy was not exercised on real hardware.

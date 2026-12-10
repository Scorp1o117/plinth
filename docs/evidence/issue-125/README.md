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

The mock backend's move does not copy files: the copy itself, the check of every file, the free-space refusal, the
rollback of an interrupted copy and the swap of the active root are covered in Rust
(`cargo test -p plinth-runtime --lib library::migrate`, `settings::`), including a copy forced across two folders on one
volume the way two disks would behave. A real second disk was not available here, so the Windows cross-volume copy was
not exercised on real hardware.

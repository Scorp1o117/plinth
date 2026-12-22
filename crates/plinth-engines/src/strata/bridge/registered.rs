//! Bind the library's logical rows to the files actually handed to Control.
use super::*;
use plinth_runtime::library::{
    import_sidecar, native_hub_commit, native_hub_manifest, ImportSidecar, IMPORT_SIDECAR,
    MANIFEST_FILE,
};

/// The installation record always stays in the library. Only an actual
/// referenced import may locate its engine inside the recorded source.
pub(super) fn package_root(b: &InstalledBuild) -> Result<PathBuf> {
    if b.mode != types::InstallMode::Referenced {
        return Ok(b.root.clone());
    }
    let source = crate::engine_build::imported_from(&b.root)
        .filter(|p| p.is_absolute() && p.parent().is_some() && p.is_dir())
        .ok_or("Missing referenced Strata installation directory")?;
    inside(&source, &b.server_exe)?;
    if b.server_exe.parent() != Some(b.bin_dir.as_path()) {
        return Err("Referenced Strata executable directory changed".into());
    }
    Ok(source)
}

pub(super) struct Import {
    folder: PathBuf,
    prefix: String,
    side: ImportSidecar,
}

impl Import {
    pub(super) fn open(lib: &Library, id: &str, files: &mut Files) -> Result<Option<Self>> {
        Self::open_as(lib, id, "import-record", files)
    }

    /// A separately imported drafter carries its own record beside its own
    /// library entry; keep that record distinct from the main model's record.
    pub(super) fn open_draft(lib: &Library, id: &str, files: &mut Files) -> Result<Option<Self>> {
        Self::open_as(lib, id, "draft-import-record", files)
    }

    fn open_as(
        lib: &Library,
        id: &str,
        role: &str,
        files: &mut Files,
    ) -> Result<Option<Self>> {
        let (folder, _) = crate::manage::model_folder(lib, id);
        let record = folder.join(IMPORT_SIDECAR);
        if !record.is_file() {
            return Ok(None);
        }
        let models = lib.root().join("models");
        inside(&models, &record)?;
        let side = import_sidecar(&folder).ok_or("Unreadable model import record")?;
        if side.referenced.is_empty() {
            return Ok(None);
        }
        if side.schema != 1 || !side.source_folder.is_absolute() {
            return Err("Invalid model import record".into());
        }
        let prefix = inside(&models, &folder)?;
        files.insert(role.into(), record);
        Ok(Some(Self { folder, prefix, side }))
    }

    pub(super) fn stamp(&self, path: &Path, proof: &mut ContentProof) -> Result<FileStamp> {
        let rel = inside(&self.side.source_folder, path)?;
        let mut rows = self.side.referenced.iter().filter(|row| row.path == rel);
        let row = rows.next().ok_or("Unregistered external Strata input")?;
        if rows.next().is_some() || row.absolute != path
            || self.folder.join(&rel).try_exists().map_err(detail)?
        {
            return Err("Ambiguous or shadowed Strata import".into());
        }
        let logical = format!("{}/{}", self.prefix, rel);
        let stamp = proof.capture(&logical, path)?;
        if stamp.size_bytes != row.size || stamp.sha256 != row.sha256 {
            return Err("Referenced Strata input differs from the import record".into());
        }
        Ok(stamp)
    }

    pub(super) fn recheck(&self, external: &BTreeMap<PathBuf, String>) -> Result<()> {
        let current = import_sidecar(&self.folder).ok_or("Missing Strata import record")?;
        if digest(&current)? != digest(&self.side)? {
            return Err("Strata import record changed".into());
        }
        for (source, logical) in external {
            let rel = inside(&self.side.source_folder, source)?;
            if format!("{}/{}", self.prefix, rel) != *logical
                || self.folder.join(&rel).try_exists().map_err(detail)?
            {
                return Err("Strata import changed during planning".into());
            }
        }
        Ok(())
    }
}

/// A native Hub row describes the entire committed package, not just the
/// files in the serving argv. Bind its inventory without changing the argv.
pub(super) fn hub_files(
    lib: &Library,
    inst: &Instance,
    path: &Path,
    files: &mut Files,
) -> Result<BTreeMap<PathBuf, FileStamp>> {
    let mut expected = BTreeMap::new();
    let models = lib.root().join("models");
    let dir = inst.model.library_id.split('/').take(3).fold(models.clone(), |p, c| p.join(c));
    if !qwen4::is_strata_native(path) || native_hub_commit(&dir).is_none() {
        return Ok(expected);
    }
    let manifest = dir.join(MANIFEST_FILE);
    inside(&models, &manifest)?;
    let variant = native_hub_manifest(&dir).ok_or("Missing native Strata inventory")?;
    files.insert("hub-manifest".into(), manifest);
    let mut total = 0u64;
    for file in variant.files {
        let source = dir.join(&file.path);
        inside(&dir, &source)?;
        let logical = inside(&models, &source)?;
        total = total.checked_add(file.size).ok_or("Strata inventory size overflow")?;
        files.insert(format!("hub/{}", file.path), source.clone());
        expected.insert(source, FileStamp {
            path: logical, size_bytes: file.size, sha256: file.sha256,
        });
    }
    if !expected.contains_key(path) || total != inst.model.size_bytes || inst.model.shards != 1 {
        return Err("Native Strata library inventory changed".into());
    }
    Ok(expected)
}

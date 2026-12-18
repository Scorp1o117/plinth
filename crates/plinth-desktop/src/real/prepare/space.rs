//! A read-only snapshot for the model download plan. The same bytes can have three
//! names (part, blob, model). Count one allocation on a common volume.
use fs4::FileExt;
use plinth_core::{
    cas::Cas,
    msg::{Code, Coded},
};
use plinth_runtime::download::{
    state::{part_paths, PartState},
    DEFAULT_SPACE_RESERVE_BYTES,
};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

type FileSpec = (String, u64, Option<String>);

#[derive(Debug, Default, Serialize)]
pub(super) struct Space {
    pub volumes: Vec<Volume>, // target first
    pub reuse: u64,
    pub resumed: u64,
    pub remaining: u64,
    pub unknown_size: bool,
    pub cross_volume: bool,
    pub cache_uncertain: bool,
    #[serde(skip)]
    pub hits: Vec<bool>,
    #[serde(skip)]
    pub fetch: u64,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Volume {
    label: String,
    #[serde(skip)]
    unresolved: bool,
    pub free: Option<u64>,
    temp: u64,
    cache_copy: u64,
    model_copy: u64,
    extra: u64,
    reserve: u64,
    pub peak: u64,
    minimum: u64,
    estimated: bool,
}

impl Volume {
    fn add(&mut self, bytes: u64) {
        self.peak = self.peak.saturating_add(bytes);
    }
}

impl Space {
    pub fn problem(&self) -> Option<Coded> {
        self.volumes.iter().find_map(|v| {
            let free = v.free?;
            (free < v.minimum).then(|| {
                Coded::new(Code::PlanDiskLow)
                    .with("drive", v.label.as_str())
                    .with("free", free)
                    .with("needed", v.minimum)
            })
        })
    }
}

struct Disk {
    id: String,
    label: String,
    free: Option<u64>,
}

// Never create a folder to measure it. A permission error does not mean that
// the parent volume owns the path (a mount point could be hidden there).
fn disk(path: &Path) -> Option<Disk> {
    let mut dir = path;
    loop {
        match fs::symlink_metadata(dir) {
            Ok(_) => break,
            Err(e) if e.kind() == ErrorKind::NotFound => dir = dir.parent()?,
            Err(_) => return None,
        }
    }
    let dir = dir.canonicalize().ok()?;
    if !dir.is_dir() {
        return None;
    }
    let volume = identity(&dir);
    #[cfg(windows)]
    if volume.is_none() {
        return remote_disk(&dir);
    }
    let (id, label) = volume?;
    Some(Disk {
        id,
        label,
        free: fs4::available_space(dir).ok(),
    })
}

#[cfg(windows)]
fn identity(dir: &Path) -> Option<(String, String)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetVolumeNameForVolumeMountPointW, GetVolumePathNameW};
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut mount = vec![0u16; 32768];
    let mut guid = [0u16; 128];
    // Both calls take NUL-terminated input and a writable buffer sized in wide chars.
    unsafe {
        if GetVolumePathNameW(path.as_ptr(), mount.as_mut_ptr(), mount.len() as u32) == 0
            || GetVolumeNameForVolumeMountPointW(mount.as_ptr(), guid.as_mut_ptr(), guid.len() as u32) == 0
        {
            return None;
        }
    }
    let name = String::from_utf16_lossy(&mount[..mount.iter().position(|c| *c == 0)?]);
    Some((
        String::from_utf16_lossy(&guid[..guid.iter().position(|c| *c == 0)?]),
        name.trim_start_matches(r"\\?\").trim_end_matches('\\').into(),
    ))
}

// SMB can reject either volume-management call above. fs4 also asks for a
// volume path, so ask for the caller's available bytes directly, only in an
// explicit plan and only at the already resolved, readable directory (#296).
#[cfg(windows)]
fn remote_disk(dir: &Path) -> Option<Disk> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW};
    const DRIVE_REMOTE: u32 = 4;
    // SAFETY: both inputs are NUL-terminated below. The first output is a
    // writable u64; the other two optional outputs are not needed.
    remote_disk_with(
        dir,
        |drive| unsafe { GetDriveTypeW(drive.as_ptr()) == DRIVE_REMOTE },
        |path| {
            let mut free = 0u64;
            let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null_mut(), null_mut()) };
            (ok != 0).then_some(free)
        },
    )
}

#[cfg(windows)]
fn remote_disk_with(
    dir: &Path,
    mapped: impl FnOnce(&[u16]) -> bool,
    available: impl FnOnce(&[u16]) -> Option<u64>,
) -> Option<Disk> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Prefix};
    let Component::Prefix(prefix) = dir.components().next()? else { return None };
    let label = match prefix.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) if !server.is_empty() && !share.is_empty() => {
            format!(r"\\{}\{}", server.to_str()?, share.to_str()?)
        }
        Prefix::Disk(c) | Prefix::VerbatimDisk(c) if dir.is_absolute() => {
            if !mapped(&[c as u16, b':' as u16, b'\\' as u16, 0]) {
                return None;
            }
            format!("{}:", c as char)
        }
        _ => return None,
    };
    let mut path: Vec<u16> = dir.as_os_str().encode_wide().collect();
    if !path.ends_with(&[b'\\' as u16]) {
        path.push(b'\\' as u16); // GetDiskFreeSpaceExW requires a trailing separator for UNC paths.
    }
    path.push(0);
    Some(Disk { id: format!("remote:{}", label.to_ascii_lowercase()), label, free: available(&path) })
}

#[cfg(unix)]
fn identity(dir: &Path) -> Option<(String, String)> {
    use std::os::unix::fs::MetadataExt;
    let dev = dir.metadata().ok()?.dev();
    let mount = dir
        .ancestors()
        .take_while(|p| p.metadata().is_ok_and(|m| m.dev() == dev))
        .last()?;
    Some((dev.to_string(), mount.display().to_string()))
}

#[derive(Default)]
struct Part {
    resumed: u64,
    allocated: Option<u64>,
    fresh: bool,
}

fn partial(dir: &Path, repo: &str, rev: &str, (name, size, sha): &FileSpec) -> Part {
    let (path, state) = part_paths(dir, repo, rev, name);
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Part {
                allocated: Some(0),
                fresh: true,
                ..Part::default()
            }
        }
        _ => return Part::default(),
    };
    // set_len is not evidence of downloaded bytes or even of physical allocation.
    let allocated = fs::File::open(path)
        .and_then(|f| f.allocated_size())
        .ok()
        .map(|n| n.min(*size));
    let valid = meta.len() == *size && (sha.is_some() || plinth_hub::probe::is_commit(rev));
    let state = valid
        .then(|| PartState::load(&state))
        .flatten()
        .filter(|s| s.belongs_to(repo, rev, name, Some(*size), sha.as_deref()));
    Part {
        resumed: state.as_ref().map_or(0, PartState::done_total),
        allocated,
        fresh: state.is_none(),
    }
}

pub(super) fn plan(root: &Path, repo: &str, rev: &str, files: &[FileSpec], native: Option<&str>, engine: u64) -> Space {
    plan_with(root, repo, rev, files, native, engine, disk)
}

/// Like [`plan`], with per-file local-reuse flags. An exact library row is already local for its
/// selected weights while a published projector beside it may still be missing; the missing entry is
/// fetched and accounted for, and never silently marked as reused just because its sibling is local.
pub(super) fn plan_with_reuse(root: &Path, repo: &str, rev: &str, files: &[FileSpec], native: Option<&str>, engine: u64, local_reuse: Option<&[bool]>) -> Space {
    plan_with_inner(root, repo, rev, files, native, engine, local_reuse, disk)
}

fn plan_with(
    root: &Path,
    repo: &str,
    rev: &str,
    files: &[FileSpec],
    native: Option<&str>,
    engine: u64,
    disk: impl FnMut(&Path) -> Option<Disk>,
) -> Space {
    plan_with_inner(root, repo, rev, files, native, engine, None, disk)
}

fn plan_with_inner(
    root: &Path,
    repo: &str,
    rev: &str,
    files: &[FileSpec],
    native: Option<&str>,
    engine: u64,
    local_reuse: Option<&[bool]>,
    mut disk: impl FnMut(&Path) -> Option<Disk>,
) -> Space {
    let store = root.join("store");
    // Cas::open creates these folders for new libraries. Only open an existing store.
    let cas = (store.join("sha256").is_dir() && store.join("tmp").is_dir())
        .then(|| Cas::open(&store).ok())
        .flatten();
    let mut known = cas.is_some() || matches!(store.join("index.json").try_exists(), Ok(false));
    let local = repo.starts_with("local/");
    let is_local = |i: usize| local_reuse.map(|flags| flags.get(i).copied().unwrap_or(false)).unwrap_or(local);
    let hits = files
        .iter()
        .enumerate()
        .map(|(i, (_, size, sha))| {
            if is_local(i) {
                return true;
            }
            let (Some(hash), Some(cas)) = (sha, &cas) else { return false };
            let hit = cas.has_blob(hash, *size);
            if !hit && cas.entry(hash).is_some() {
                // An unreadable or inconsistent index entry cannot prove a miss.
                known = false;
            }
            hit
        })
        .collect();
    // A remote request short-circuits only on a CAS hit. A same-length
    // destination alone does not stop the downloader from creating a new part.
    let revision = match native {
        Some(file) => format!("{rev}-{}", &plinth_core::hash::sha256_bytes(file.as_bytes())[..16]),
        None => rev.replace('/', "_"),
    };
    let models = root.join("models").join(repo).join(revision);
    let downloads = root.join("downloads");
    let mut paths = HashMap::new();
    let mut ids = HashMap::new();
    let mut volumes = Vec::new();
    let mut locate = |p: PathBuf| {
        *paths.entry(p.clone()).or_insert_with(|| {
            let d = disk(&p);
            let id = d.as_ref().map(|d| d.id.clone());
            // Unresolved paths share an unknown row. They cannot prove a split
            // across volumes, or a lack of space.
            if let Some(i) = ids.get(&id) {
                return *i;
            }
            let i = volumes.len();
            ids.insert(id, i);
            volumes.push(Volume {
                label: d.as_ref().map_or_else(|| root.display().to_string(), |d| d.label.clone()),
                unresolved: d.is_none(),
                free: d.and_then(|d| d.free),
                ..Volume::default()
            });
            i
        })
    };
    locate(models.clone());
    let tmp = locate(downloads.clone());
    let cache = locate(store.join("sha256"));
    let staging = locate(store.join("tmp"));
    let destinations: Vec<_> = files
        .iter()
        .map(|(name, _, _)| {
            let parent = Path::new(name).parent().unwrap_or(Path::new(""));
            if native.is_some() || !parent.components().all(|p| matches!(p, std::path::Component::Normal(_))) {
                0
            } else {
                locate(models.join(parent))
            }
        })
        .collect();
    if engine > 0 {
        let i = locate(root.join("engines"));
        let v = &mut volumes[i];
        v.extra = engine;
        v.estimated = true;
        v.add(engine);
    }
    let mut space = Space {
        volumes,
        hits,
        cache_uncertain: !known,
        ..Space::default()
    };
    // A native pack is hard-linked under downloads before the directory
    // is renamed into models, even when every file is already cached.
    stage_costs(&mut space, files, tmp, staging, cache, native.is_some());
    account(&mut space, files, tmp, cache, &destinations, known, |i| is_local(i), |f| {
        partial(&downloads, repo, rev, f)
    });
    space
}

fn stage_costs(s: &mut Space, files: &[FileSpec], tmp: usize, staging: usize, cache: usize, native: bool) {
    let split = |a: usize, b: usize| a != b && !s.volumes[a].unresolved && !s.volumes[b].unresolved;
    let pack_split = native && split(tmp, cache);
    let import_split = split(tmp, staging) && split(staging, cache);
    if !pack_split && !import_split {
        return;
    }
    for (i, (_, size, _)) in files.iter().enumerate() {
        // A missing blob already has a part on the downloads volume. For
        // cached packs there is no part to account for the stage there.
        let index = if pack_split && s.hits[i] {
            tmp
        } else if import_split && !s.hits[i] {
            staging
        } else {
            continue;
        };
        s.cross_volume = true;
        let v = &mut s.volumes[index];
        v.temp = v.temp.saturating_add(*size);
        v.add(*size);
        v.estimated = true;
    }
}

fn account(
    space: &mut Space,
    files: &[FileSpec],
    tmp: usize,
    cache: usize,
    targets: &[usize],
    known: bool,
    local: impl Fn(usize) -> bool,
    part: impl Fn(&FileSpec) -> Part,
) {
    let mut paths = HashSet::new();
    let mut blobs = HashSet::new();
    let mut guaranteed = HashMap::new();
    for (i, file @ (name, ref_size, sha)) in files.iter().enumerate() {
        let size = *ref_size;
        if !paths.insert(name) {
            continue;
        }
        if size == 0 {
            space.unknown_size = true;
            continue;
        }
        let blob = (sha.is_some(), sha.as_ref().unwrap_or(name), size);
        let unique = blobs.insert(blob);
        let dest = targets[i];
        if !local(i) && cache != dest && !space.volumes[cache].unresolved && !space.volumes[dest].unresolved {
            // A cross-volume materialization needs one copy per name. Today's
            // hardlink-only transport can refuse it: show the cost as a warning.
            space.cross_volume = true;
            let v = &mut space.volumes[dest];
            v.model_copy = v.model_copy.saturating_add(size);
            v.estimated = true;
            v.add(size);
        }
        if space.hits[i] {
            if unique {
                space.reuse = space.reuse.saturating_add(size);
            }
            continue;
        }
        space.fetch = space.fetch.saturating_add(size);
        let p = part(file);
        space.remaining = space.remaining.saturating_add(size.saturating_sub(p.resumed));
        space.resumed = space.resumed.saturating_add(p.resumed);
        if tmp != cache && unique && !space.volumes[tmp].unresolved && !space.volumes[cache].unresolved {
            space.cross_volume = true;
            let v = &mut space.volumes[cache];
            v.cache_copy = v.cache_copy.saturating_add(size);
            v.estimated = true;
            v.add(size);
        }
        let v = &mut space.volumes[tmp];
        let growth = size.saturating_sub(p.allocated.unwrap_or(p.resumed));
        v.temp = v.temp.saturating_add(growth);
        v.add(growth);
        // Different paths to the same missing blob can be in flight together.
        // Their temporary peak is an upper bound. Only one copy is guaranteed.
        let exact = known && p.allocated.is_some() && tmp == cache;
        let floor = if exact { growth } else { 0 };
        guaranteed
            .entry(blob)
            .and_modify(|(n, fresh): &mut (u64, bool)| {
                *n = (*n).min(floor);
                *fresh &= p.fresh && exact;
            })
            .or_insert((floor, p.fresh && exact));
        v.estimated |= !unique || !exact;
        if p.fresh {
            v.reserve = DEFAULT_SPACE_RESERVE_BYTES;
        }
    }
    let v = &mut space.volumes[tmp];
    v.add(v.reserve);
    // The runtime checks the reserve only when allocating a new part. Resumed
    // writes can follow the last allocation, so never add that reserve to them.
    let mut fresh = 0u64;
    let mut resumed = 0u64;
    let mut needs_reserve = false;
    for (bytes, new) in guaranteed.into_values() {
        if new {
            fresh = fresh.saturating_add(bytes);
            needs_reserve = true;
        } else {
            resumed = resumed.saturating_add(bytes);
        }
    }
    v.minimum = fresh.saturating_add(resumed.max(if needs_reserve { v.reserve } else { 0 }));
    v.estimated |= v.minimum < v.peak;
}

#[cfg(test)]
mod tests;

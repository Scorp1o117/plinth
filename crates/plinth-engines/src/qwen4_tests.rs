//! Tests of what the three Qwen4 engines reuse and what Strata is given as its PLE table: content identity of the model files
//! (a derived folder is never shared by two different files because they have the same sizes) and the PLE source of the
//! Strata GGUF route (a single-file GGUF never reaches an index that is not there).
//!
//! The fixtures are tiny: GGUF headers a few hundred bytes long, and sparse files that have the sizes of the verified set and
//! hold nothing. No test reads those, converts anything or starts an engine.

use std::path::{Path, PathBuf};

use plinth_core::fingerprint::write_stamp;
use plinth_core::msg::{Code, HasCode};

use crate::adapter::{EngineAdapter, NoProgress};
use crate::error::Error;
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::model_digest::{self, Origin};
use crate::polystrata::PolyStrataAdapter;
use crate::qwen4::{self, SetState, GGUF_SHARDS};
use crate::strata::StrataAdapter;
use crate::types::*;

/// A GGUF file a few hundred bytes long: the architecture, a block count and a tensor list that has the PLE table when `ple` is
/// set. `fill` is the last 32 bytes, so two files with the same size can differ in content.
pub(crate) fn gguf(dir: &Path, name: &str, ple: bool, fill: u8) -> PathBuf {
    gguf_with(dir, name, if ple { &["per_layer_token_embd.weight"] } else { &[] }, fill)
}

/// [`gguf`] with the tensors named (after `blk.0.attn_q.weight`). A PLE tensor is a real Q8_0 `[128, 2]` table inside
/// the data section so the same fixture is usable by the structure hardening; the 32 trailing fill bytes keep two files
/// of the same shape different in content.
pub(crate) fn gguf_with(dir: &Path, name: &str, tensors: &[&str], fill: u8) -> PathBuf {
    let has_ple = tensors.iter().any(|t| *t == qwen4::PLE_TENSOR);
    let mut b = crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").u32("qwen4exp.block_count", 41).tensor("blk.0.attn_q.weight");
    for t in tensors {
        b = if *t == qwen4::PLE_TENSOR { b.tensor_typed(qwen4::PLE_TENSOR, &[128, 2], 8, 0) } else { b.tensor(t) };
    }
    if has_ple {
        b = b.data(128 / 32 * 34 * 2);
    }
    let mut bytes = b.build();
    bytes.extend(vec![fill; 32]);
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A standalone PLE table for the old issue #62/#165 tests: exactly one `per_layer_token_embd.weight` tensor (Q8_0,
/// `[128, 2]`) filling its data section.
pub(crate) fn ple_table_gguf(dir: &Path, name: &str, fill: u8) -> PathBuf {
    let mut bytes = crate::gguf::testutil::Builder::new()
        .tensor_typed(qwen4::PLE_TENSOR, &[128, 2], 8, 0)
        .data(128 / 32 * 34 * 2)
        .build();
    if let Some(b) = bytes.last_mut() {
        *b ^= fill;
    }
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A GGUF header of another architecture, as the reporter's file has it (issue #165): `qwen35`, and no per-layer token table.
pub(crate) fn qwen35(dir: &Path, name: &str) -> PathBuf {
    let mut bytes = crate::gguf::testutil::Builder::new().str("general.architecture", "qwen35").u32("qwen35.block_count", 40).tensor("blk.0.attn_q.weight").build();
    bytes.extend(vec![5u8; 32]);
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A file of `len` bytes that holds nothing and takes no disk: marked sparse before it is given its size (on Windows an unmarked file
/// of 36 GB reserves its space, and several tests at once would fill the drive).
pub(crate) fn sparse_file(f: &Path, len: u64) {
    let file = std::fs::File::create(f).unwrap();
    #[cfg(windows)]
    {
        let ok = std::process::Command::new("fsutil").args(["sparse", "setflag"]).arg(f).output().is_ok_and(|o| o.status.success());
        assert!(ok, "fsutil could not mark {} sparse", f.display());
    }
    file.set_len(len).unwrap();
}

/// Sparse files with the sizes of the verified set (they hold nothing).
fn pinned_size_files(dir: &Path, tag: &str) -> Vec<PathBuf> {
    std::fs::create_dir_all(dir).unwrap();
    GGUF_SHARDS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let f = dir.join(format!("{tag}-{i}.gguf"));
            sparse_file(&f, p.size);
            f
        })
        .collect()
}

pub(crate) fn model_of(shards: Vec<PathBuf>) -> ModelFiles {
    let facts = crate::gguf::read_facts(&shards[0]).unwrap_or_default();
    ModelFiles { name: "m".into(), shards, total_bytes: 0, facts, companions: vec![] }
}

/// The three kinds of model that have the sizes of the verified set.
pub(crate) struct Sets {
    /// The content was shown to have the published hashes (as a download records them).
    pub verified: ModelFiles,
    /// The same sizes and another content, whose digest is known.
    pub other: ModelFiles,
    /// The same sizes, nobody has looked at the content.
    pub unhashed: ModelFiles,
}

pub(crate) fn pinned_size_sets(root: &Path, lib: &Library) -> Sets {    // verified: the published hashes, on record as a download leaves them (the digest of this version of each file)
    let vfiles = pinned_size_files(&root.join("verified"), "v");
    for (f, pin) in vfiles.iter().zip(GGUF_SHARDS.iter()) {
        model_digest::record(lib, f, pin.sha256, Origin::Download).unwrap();
    }
    // other: same sizes, a digest that is not the published one
    let ofiles = pinned_size_files(&root.join("other"), "o");
    for (i, f) in ofiles.iter().enumerate() {
        model_digest::record(lib, f, &format!("{:064x}", 0xabcd_u64 + i as u64), Origin::Import).unwrap();
    }
    let ufiles = pinned_size_files(&root.join("unhashed"), "u");
    Sets { verified: model_of(vfiles), other: model_of(ofiles), unhashed: model_of(ufiles) }
}

/// A model of the verified sizes whose shard 1 has the digest the file had before the official MTP re-upload of 2026-12-07,
/// as a download from before that day leaves it.
fn pre_mtp_model(root: &Path, lib: &Library) -> ModelFiles {
    let files = pinned_size_files(&root.join("pre-mtp"), "p");
    for (i, f) in files.iter().enumerate() {
        let sha = if i == 0 { qwen4::accepted_hashes(0)[1] } else { GGUF_SHARDS[i].sha256 };
        model_digest::record(lib, f, sha, Origin::Download).unwrap();
    }
    model_of(files)
}

fn install(lib: &Library, scratch: &Path, engine: EngineId, version: &str, exe: &str, tools: &[&str]) -> InstalledBuild {
    let d = lib.build_dir(engine, &format!("{version}-cuda13"));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(exe), b"exe").unwrap();
    let ctl = scratch.join(format!("ctl-{}", engine.as_str()));
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    for t in tools {
        std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
    }
    std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
    let py = scratch.join("python.exe");
    std::fs::write(&py, b"py").unwrap();
    std::fs::write(
        d.join("engine.json"),
        serde_json::json!({
            "engine": engine.as_str(), "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": exe, "bin_dir": "",
            "components": { "python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    // the control version of a Strata build is what its identity file says
    std::fs::write(d.join(crate::update::other::IDENTITY_FILE), serde_json::json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
    crate::engine_build::installed_builds(lib, engine).into_iter().next().expect("the fake build is found")
}

pub(crate) fn strata_build(lib: &Library, scratch: &Path) -> InstalledBuild {
    install(lib, scratch, EngineId::Strata, "0.1.74", "strata-q4-lite.exe", &crate::strata::GGUF_TOOLS)
}

pub(crate) fn poly_build(lib: &Library, scratch: &Path) -> InstalledBuild {
    install(lib, scratch, EngineId::Polystrata, "0.1.66", "strata-poly.exe", &["strata_tokenizer.py"])
}

/// Stamps a derived folder for these inputs, as a finished conversion does.
fn stamp(dir: &Path, inputs: &plinth_core::fingerprint::Inputs, file: &str) {
    std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
    std::fs::write(dir.join(file), b"derived").unwrap();
    write_stamp(dir, inputs, &[PathBuf::from(file)]).unwrap();
}

// ---- the content of the model files names what is reused ------------------------------------------------------------------

#[test]
fn the_verified_set_is_recognized_by_content_and_nothing_else_by_size() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    assert_eq!(qwen4::set_state(&lib, &s.verified), SetState::Verified, "the published hashes are on record");
    assert_eq!(qwen4::set_state(&lib, &s.other), SetState::Other, "same sizes, another digest");
    assert_eq!(qwen4::set_state(&lib, &s.unhashed), SetState::SizesOnly, "same sizes, content not looked at");
    // the verified set keeps exactly the identity every stamp of an existing library has
    assert_eq!(qwen4::conversion_sources(&lib, &s.verified), qwen4::gguf_sources());
    let roles = |m: &ModelFiles| qwen4::conversion_sources(&lib, m).into_iter().map(|x| x.role).collect::<Vec<_>>();
    assert_eq!(roles(&s.other), ["content:shard-1", "content:shard-2"]);
    assert_eq!(roles(&s.unhashed), ["unhashed:shard-1", "unhashed:shard-2"]);
    // the label and the warning are not the digest's to change: the other file is still a different model
    let w = qwen4::content_warnings(&lib, "Strata", &s.other).join(" ");
    assert!(w.contains("same sizes") && w.contains("SHA-256") && w.contains("may not run them"), "{w}");
    assert!(qwen4::content_warnings(&lib, "Strata", &s.verified).is_empty());
    assert!(qwen4::content_warnings(&lib, "Strata", &s.unhashed).is_empty(), "nothing is claimed either way before the content is looked at");
    let base = Support { level: SupportLevel::Works, reasons: vec![], warnings: vec![] };
    let said = |m: &ModelFiles| qwen4::gguf_support(&lib, base.clone(), m, "Strata", vec![]);
    assert!(said(&s.verified).reasons.join(" ").contains("This is the verified"));
    assert!(!said(&s.unhashed).reasons.join(" ").contains("This is the verified"), "no claim before the content is checked");
    assert!(said(&s.unhashed).reasons.join(" ").contains("has not been checked yet"));
    assert!(!said(&s.other).warnings.is_empty() && !said(&s.other).reasons.join(" ").contains("This is the verified"));
}

#[test]
fn both_accepted_digests_of_shard_1_are_the_verified_file() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    let old = pre_mtp_model(t.path(), &lib);
    for m in [&s.verified, &old] {
        assert_eq!(qwen4::set_state(&lib, m), SetState::Verified, "the file before and the file after the MTP re-upload are both the published one");
        assert!(qwen4::content_warnings(&lib, "Strata", m).is_empty(), "neither is 'another file'");
        assert!(crate::basalt::native_pack::selected_is_sc117(&lib, m), "the native pack offer says it is the same model for both");
    }
    // each variant is named by the digest its own file has: one model, two file versions for a conversion's identity
    let ids = |m: &ModelFiles| qwen4::content_ids(&lib, m);
    assert_eq!(ids(&s.verified)[0], qwen4::accepted_hashes(0)[0]);
    assert_eq!(ids(&old)[0], qwen4::accepted_hashes(0)[1]);
    assert_eq!(ids(&s.verified)[1], ids(&old)[1], "shard 2 has one digest");
    assert_ne!(qwen4::input_identity(&lib, &s.verified).id, qwen4::input_identity(&lib, &old).id);
    // the conversion check compares each file with the digest it has, not with one fixed digest
    let pins = |m: &ModelFiles| qwen4::conversion_files(&lib, m).into_iter().map(|(_, _, p)| p.map(|p| p.sha256.to_string())).collect::<Vec<_>>();
    assert_eq!(pins(&s.verified)[0].as_deref(), Some(qwen4::accepted_hashes(0)[0]));
    assert_eq!(pins(&old)[0].as_deref(), Some(qwen4::accepted_hashes(0)[1]));
}

#[test]
fn an_mtp_upgrade_keeps_the_verified_model_recognised() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let m = pre_mtp_model(t.path(), &lib);
    assert_eq!(qwen4::set_state(&lib, &m), SetState::Verified);
    let before = qwen4::content_ids(&lib, &m);
    // the upgrade replaces shard 1 with the patched file and records its digest for that version of the file
    model_digest::record(&lib, &m.shards[0], qwen4::accepted_hashes(0)[0], Origin::Download).unwrap();
    assert_eq!(qwen4::set_state(&lib, &m), SetState::Verified, "the shard the upgrade wrote is the verified file too");
    assert!(qwen4::content_warnings(&lib, "PolyStrata", &m).is_empty());
    assert!(crate::basalt::native_pack::selected_is_sc117(&lib, &m));
    let after = qwen4::content_ids(&lib, &m);
    assert_eq!(after[0], qwen4::accepted_hashes(0)[0], "the identity names the file that is there now");
    assert_ne!(before[0], after[0], "a different file gets a different identity, so no derived folder is shared between them");
}

#[test]
fn the_family_name_of_a_gguf_set_is_read_from_its_own_file_name_and_never_guessed() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("set");
    let p1 = gguf_with(&dir, "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf", &[], 1);
    gguf_with(&dir, "Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf", &[], 1);
    assert_eq!(qwen4::gguf_family_model_name(&ModelFiles::from_gguf(&p1).unwrap()), Some("qwen4-35b-a3b-ud-q4_k_xl"));
    let iq4 = t.path().join("iq4");
    let q1 = gguf_with(&iq4, "Qwen4-35B-A3B-UD-IQ4_XS-00001-of-00002.gguf", &[], 1);
    gguf_with(&iq4, "Qwen4-35B-A3B-UD-IQ4_XS-00002-of-00002.gguf", &[], 1);
    assert_eq!(qwen4::gguf_family_model_name(&ModelFiles::from_gguf(&q1).unwrap()), Some("qwen4-35b-a3b-ud-iq4_xs"));
    // a name that does not say which build it is is no guess at all (the control server drops --vision for it)
    let plain = gguf_with(&t.path().join("plain"), "m.gguf", &[], 1);
    assert_eq!(qwen4::gguf_family_model_name(&ModelFiles::from_gguf(&plain).unwrap()), None);
}

#[test]
fn the_sc117_proof_is_by_content_for_every_pinned_tier_not_only_the_measured_one() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    // one UD tier and one GSQ tier: part 1 at the tier's size, part 2 at the published size where the tier pins one (every UD tier does)
    // and at an arbitrary size for a GSQ tier, which publishes shard 1 only.
    for (tag, label, part2) in [("ud", "UD-Q4_K_XL", GGUF_SHARDS[1].size), ("gsq", "IQ2_S", 1 << 20)] {
        let tier = crate::mtp::tier(label).unwrap_or_else(|| panic!("{label} is a pinned tier"));
        let dir = t.path().join(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join(format!("{tag}-00001-of-00002.gguf"));
        sparse_file(&p1, tier.size);
        let p2 = dir.join(format!("{tag}-00002-of-00002.gguf"));
        sparse_file(&p2, part2);
        let mut m = model_of(vec![p1.clone(), p2.clone()]);
        m.facts.architecture = Some(qwen4::ARCH.into());
        // the sizes alone are no proof: nothing is known about the content yet
        assert!(qwen4::sc117_tier(&lib, &m).is_none(), "{label}");
        assert!(!qwen4::is_sc117_set(&lib, &m), "{label}");
        // a tier that pins shard 2 needs its published content too; the GSQ tiers pin shard 1 only
        if let Some(pin) = tier.shard2 {
            assert_eq!(pin.size, part2, "{label}: the fixture has the published second part's size");
            model_digest::record(&lib, &p2, pin.sha256, Origin::Download).unwrap();
        }
        // the old shard's digest: SC117's abliterated file set, in this tier, before the official MTP re-upload
        model_digest::record(&lib, &p1, tier.old_sha256, Origin::Download).unwrap();
        let (found, state) = qwen4::sc117_tier(&lib, &m).expect("the content names the tier");
        assert_eq!((found.tier, state), (tier.tier, crate::mtp::State::Old), "{label}: the tier is read from the MTP table");
        assert!(qwen4::is_sc117_set(&lib, &m), "{label}: the file set is SC117's");
        assert!(crate::basalt::native_pack::selected_is_sc117(&lib, &m), "{label}: the native pack offer says it is the same model");
        // the new shard's digest is the same model after the re-upload
        model_digest::record(&lib, &p1, tier.new_sha256, Origin::Download).unwrap();
        assert!(qwen4::is_sc117_set(&lib, &m), "{label}: the patched shard is the same model");
        assert_eq!(qwen4::sc117_tier(&lib, &m).map(|(_, s)| s), Some(crate::mtp::State::UpToDate), "{label}");
        // what a plan or a warning shows still names the tier the engines were measured with, for a tier that is not it
        let w = qwen4::gguf_warnings("Basalt", &m).join(" ");
        if label == "UD-Q4_K_XL" {
            assert!(w.is_empty(), "the measured set needs no warning: {w}");
        } else {
            assert!(w.contains("UD-Q4_K_XL"), "{label}: {w}");
        }
        // the same name and size with another content is not that tier, and not this model
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).open(&p1).unwrap();
            f.write_all(&[0x7f]).unwrap();
        }
        assert_eq!(std::fs::metadata(&p1).unwrap().len(), tier.size, "the size did not change");
        model_digest::record(&lib, &p1, &format!("{:064x}", 0xdead_beef_u64), Origin::Import).unwrap();
        assert!(qwen4::sc117_tier(&lib, &m).is_none(), "{label}: same name and size, another content is no tier");
        assert!(!qwen4::is_sc117_set(&lib, &m), "{label}");
        assert!(!crate::basalt::native_pack::selected_is_sc117(&lib, &m), "{label}");
    }
}

#[test]
fn the_file_table_and_the_mtp_table_name_the_same_shard_1() {
    let tier = crate::mtp::tier("UD-Q4_K_XL").expect("the UD-Q4_K_XL tier is in the MTP table");
    assert_eq!(crate::mtp::UD_Q4_K_XL.new_sha256, tier.new_sha256);
    assert_eq!(qwen4::GGUF_SHARDS[0].name, tier.file);
    assert_eq!(qwen4::GGUF_SHARDS[0].size, tier.size);
    assert_eq!(qwen4::GGUF_SHARDS[0].sha256, tier.new_sha256, "the table of files names the current digest");
    assert_eq!(qwen4::accepted_hashes(0), [tier.new_sha256, tier.old_sha256]);
    assert_eq!(qwen4::accepted_hashes(1), [qwen4::GGUF_SHARDS[1].sha256]);
    assert!(qwen4::accepted_hashes(2).is_empty());
    assert_eq!(qwen4::accepted_hash(0, &tier.old_sha256.to_ascii_uppercase()), Some(tier.old_sha256));
    assert_eq!(qwen4::accepted_hash(0, "00"), None);
    // the two tables name the same second part, and the number is written once: GGUF_SHARDS reads it from the tier
    let part2 = tier.shard2.expect("the measured tier publishes shard 2");
    assert_eq!(qwen4::GGUF_SHARDS[1].name, part2.file);
    assert_eq!(qwen4::GGUF_SHARDS[1].size, part2.size);
    assert_eq!(qwen4::GGUF_SHARDS[1].sha256, part2.sha256, "the table of files names the published second part");
    // the model-less identities of a pack exist for both variants
    let variants = qwen4::gguf_source_variants();
    assert_eq!(variants.len(), 2);
    assert_eq!(variants[0][0].sha256, tier.new_sha256);
    assert_eq!(variants[1][0].sha256, tier.old_sha256);
    assert_eq!(variants[0][1].sha256, variants[1][1].sha256);
}

#[test]
fn a_second_part_of_another_content_or_a_missing_one_is_not_the_sc117_set() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    // UD-Q5_K_XL publishes its own second part (15.36 GB, not the shared 11.52 GB file), so a set of it is proven end to end
    let tier = crate::mtp::tier("UD-Q5_K_XL").expect("a pinned tier");
    let part2 = tier.shard2.expect("UD-Q5_K_XL publishes shard 2");
    let dir = t.path().join("q5");
    std::fs::create_dir_all(&dir).unwrap();
    let p1 = dir.join("q5-00001-of-00002.gguf");
    sparse_file(&p1, tier.size);
    let p2 = dir.join("q5-00002-of-00002.gguf");
    sparse_file(&p2, part2.size);
    let mut m = model_of(vec![p1.clone(), p2.clone()]);
    m.facts.architecture = Some(qwen4::ARCH.into());
    model_digest::record(&lib, &p1, tier.old_sha256, Origin::Download).unwrap();
    // shard 1 is proven, but the pinned shard 2 has no digest yet: the set is not
    assert!(qwen4::sc117_tier(&lib, &m).is_some(), "shard 1 names the tier");
    assert!(!qwen4::is_sc117_set(&lib, &m), "a pinned second part whose content is unknown is no proof");
    // the published second part: the set is SC117's
    model_digest::record(&lib, &p2, part2.sha256, Origin::Download).unwrap();
    assert!(qwen4::is_sc117_set(&lib, &m));
    assert!(crate::basalt::native_pack::selected_is_sc117(&lib, &m));
    // the same size and another content in shard 2: not SC117's
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).open(&p2).unwrap();
        f.write_all(&[0x7f]).unwrap();
    }
    assert_eq!(std::fs::metadata(&p2).unwrap().len(), part2.size, "the size did not change");
    model_digest::record(&lib, &p2, &format!("{:064x}", 0xbad_u64), Origin::Import).unwrap();
    assert!(!qwen4::is_sc117_set(&lib, &m), "another content in shard 2 is not the published file");
    // and a set without its second part is not the two-part file set, whatever shard 1 is
    let single = model_of(vec![p1.clone()]);
    assert!(!qwen4::is_sc117_set(&lib, &single), "shard 1 alone is not the file set");
    // a GSQ tier publishes shard 1 only: its set is proven by shard 1's content and the split's shape
    let gsq = crate::mtp::tier("IQ3_XXS").expect("a pinned tier");
    assert!(gsq.shard2.is_none());
    let gdir = t.path().join("gsq");
    std::fs::create_dir_all(&gdir).unwrap();
    let g1 = gdir.join("iq3-00001-of-00002.gguf");
    sparse_file(&g1, gsq.size);
    let g2 = gdir.join("iq3-00002-of-00002.gguf");
    sparse_file(&g2, 1 << 20);
    let gm = model_of(vec![g1.clone(), g2]);
    model_digest::record(&lib, &g1, gsq.new_sha256, Origin::Download).unwrap();
    assert!(qwen4::is_sc117_set(&lib, &gm), "a GSQ tier is proven by its shard 1 and the split's shape");
}

#[test]
fn strata_reports_missing_gguf_tool_without_downloading_or_editing_control() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let build = strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib);
    let initial = strata.gguf_inputs(&build).unwrap().fingerprint().unwrap();
    let helper = build.components["control_dir"].join("tools").join("make_profile.py");
    let original = std::fs::read(&helper).unwrap();
    std::fs::remove_file(&helper).unwrap();
    let error = strata.gguf_inputs(&build).unwrap_err();
    assert!(matches!(
        &error,
        crate::Error::Io { path, source } if path == &helper && source.kind() == std::io::ErrorKind::NotFound
    ));
    let coded = error.coded();
    assert_eq!(coded.code, Code::IoError);
    assert_eq!(coded.params["path"], helper.to_string_lossy().as_ref());
    assert!(coded.params["detail"].as_str().unwrap().contains("managed Strata"));
    let error = error.to_string();
    assert!(error.contains("Strata GGUF preparation requires"), "{error}");
    assert!(error.contains("make_profile.py"), "{error}");
    assert!(error.contains("managed Strata"), "{error}");
    assert!(!helper.exists());
    std::fs::create_dir(&helper).unwrap();
    let unreadable = strata.gguf_inputs(&build).unwrap_err();
    assert!(matches!(
        &unreadable,
        crate::Error::Io { path, source } if path == &helper && source.kind() != std::io::ErrorKind::NotFound
    ), "a directory is not an absent helper: {unreadable:?}");
    let unreadable = unreadable.to_string();
    assert!(!unreadable.contains("which is missing"), "{unreadable}");
    std::fs::remove_dir(&helper).unwrap();
    std::fs::write(helper, original).unwrap();
    assert_eq!(initial, strata.gguf_inputs(&build).unwrap().fingerprint().unwrap());
}

#[test]
fn strata_and_polystrata_never_share_a_prepared_folder_between_files_of_the_same_sizes() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    let strata = StrataAdapter::new(lib.clone());
    let poly = PolyStrataAdapter::new(lib.clone());
    let sb = strata_build(&lib, t.path());
    let pb = poly_build(&lib, t.path());

    // Strata: a stamped folder of the verified set
    let iv = strata.gguf_inputs_for(&sb, Some(&s.verified)).unwrap();
    assert_eq!(iv.fingerprint().unwrap(), strata.gguf_inputs(&sb).unwrap().fingerprint().unwrap(), "stamps written before this stay valid");
    let (dir_v, _) = strata.gguf_status_for(&sb, &s.verified).unwrap();
    stamp(&dir_v, &iv, "trunk40.gguf");
    assert!(strata.gguf_status_for(&sb, &s.verified).unwrap().1.usable());
    for (name, m) in [("another content", &s.other), ("content not looked at", &s.unhashed)] {
        let (dir, st) = strata.gguf_status_for(&sb, m).unwrap();
        assert!(!st.usable(), "Strata reused the folder of the verified set for {name}");
        assert_ne!(dir, dir_v, "{name}");
    }
    assert_ne!(
        strata.gguf_inputs_for(&sb, Some(&s.other)).unwrap().fingerprint().unwrap(),
        strata.gguf_inputs_for(&sb, Some(&s.unhashed)).unwrap().fingerprint().unwrap()
    );

    // PolyStrata: the same for the tokenizer folder
    let pv = poly.tokenizer_inputs_for(&pb, Some(&s.verified)).unwrap();
    let (pdir_v, _) = poly.tokenizer_status_for(&pb, &s.verified).unwrap();
    stamp(&pdir_v, &pv, "tokenizer/tokenizer.json");
    assert!(poly.tokenizer_status_for(&pb, &s.verified).unwrap().1.usable());
    for (name, m) in [("another content", &s.other), ("content not looked at", &s.unhashed)] {
        let (dir, st) = poly.tokenizer_status_for(&pb, m).unwrap();
        assert!(!st.usable(), "PolyStrata reused the folder of the verified set for {name}");
        assert_ne!(dir, pdir_v, "{name}");
    }
}

#[test]
fn a_file_replaced_under_the_same_name_size_and_time_is_not_reused_once_its_digest_differs() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let strata = StrataAdapter::new(lib.clone());
    let sb = strata_build(&lib, t.path());
    let f = gguf(t.path(), "m.gguf", true, 1);
    let m = model_of(vec![f.clone()]);
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let inputs = strata.gguf_inputs_for(&sb, Some(&m)).unwrap();
    assert_eq!(inputs.sources[0].role, "content:shard-1");
    let (dir, _) = strata.gguf_status_for(&sb, &m).unwrap();
    stamp(&dir, &inputs, "trunk40.gguf");
    assert!(strata.gguf_status_for(&sb, &m).unwrap().1.usable());

    // another file of the same size takes the place of the first, and gets the first one's modification time
    let before = std::fs::metadata(&f).unwrap().modified().unwrap();
    let other = gguf(t.path(), "m.gguf", true, 2);
    assert_eq!(other, f);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(before).unwrap();
    // path, size and time cannot tell the two apart, so a digest cached by them still answers for the old content;
    // the digest of the file as it is now (read again) is what decides
    std::fs::remove_file(model_digest::cache_path(&lib)).unwrap();
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let st = strata.gguf_status_for(&sb, &m).unwrap().1;
    assert!(!st.usable(), "the folder stamped for the old content was reused for the new one");
    assert_ne!(strata.gguf_inputs_for(&sb, Some(&m)).unwrap().fingerprint().unwrap(), inputs.fingerprint().unwrap());
}

#[test]
fn files_with_the_same_sizes_and_different_content_get_different_content_identities() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let a = model_of(vec![gguf(&t.path().join("a"), "m.gguf", true, 1)]);
    let b = model_of(vec![gguf(&t.path().join("b"), "m.gguf", true, 2)]);
    assert_eq!(std::fs::metadata(&a.shards[0]).unwrap().len(), std::fs::metadata(&b.shards[0]).unwrap().len());
    // before anything is hashed, nothing can be found for either
    assert!(qwen4::conversion_sources(&lib, &a)[0].role.starts_with(qwen4::UNHASHED));
    assert!(!qwen4::hashing_sentences(&lib, &a).is_empty());
    qwen4::resolve_content(&lib, &a, &NoProgress).unwrap();
    qwen4::resolve_content(&lib, &b, &NoProgress).unwrap();
    assert!(qwen4::hashing_sentences(&lib, &a).is_empty(), "read once, remembered");
    let (sa, sb) = (qwen4::conversion_sources(&lib, &a), qwen4::conversion_sources(&lib, &b));
    assert_eq!((sa[0].role.as_str(), sb[0].role.as_str()), ("content:shard-1", "content:shard-1"));
    assert_ne!(sa[0].sha256, sb[0].sha256);
}

#[test]
fn the_plan_says_it_will_read_the_file_once_and_how_big_it_is() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sb = strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
    let plan = strata.plan(&m, &LaunchOptions::default()).unwrap();
    let d = plan.derived.expect("the folder for content nobody has hashed does not exist");
    assert_eq!(d.state, "missing");
    let first = &d.conversion_steps[0];
    assert!(first.contains("SHA-256") && first.contains("GB") && first.contains("m.gguf"), "{first}");
    let _ = sb;
    // after the file was read once the plan does not ask for it again
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let plan = strata.plan(&m, &LaunchOptions::default()).unwrap();
    assert!(!plan.derived.unwrap().conversion_steps.iter().any(|s| s.contains("SHA-256")));
}

// ---- the PLE table of Strata -----------------------------------------------------------------------------------------------

pub(crate) fn run_args(spec: &LaunchSpec) -> Vec<String> {
    fn find(v: &serde_json::Value) -> Option<Vec<String>> {
        match v {
            serde_json::Value::Array(a) if a.iter().any(|x| x == "--pack") => Some(a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
            serde_json::Value::Array(a) => a.iter().find_map(find),
            serde_json::Value::Object(o) => o.values().find_map(find),
            _ => None,
        }
    }
    spec.files.iter().find_map(|f| find(&serde_json::from_str(&f.contents).ok()?)).expect("the run file has the engine's arguments")
}

pub(crate) fn value_after(args: &[String], flag: &str) -> String {
    let i = args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("{flag} is not an argument: {args:?}"));
    args[i + 1].clone()
}

/// Plans a model, then "prepares" it from a derived folder stamped for it (no conversion runs) and builds the launch.
fn plan_prepare_and_launch(lib: &Library, scratch: &Path, m: &ModelFiles) -> crate::Result<(PrepPlan, LaunchSpec)> {
    let (plan, _prepared, spec) = plan_prepare_and_launch_with(lib, scratch, m)?;
    Ok((plan, spec))
}

/// The derived folder a finished conversion of `m` leaves, stamped for it (no conversion runs).
pub(crate) fn stamp_strata_gguf(lib: &Library, scratch: &Path, m: &ModelFiles) {
    let strata = StrataAdapter::new(lib.clone());
    let sb = strata_build(lib, scratch);
    // the conversion's result, as a finished conversion leaves it
    qwen4::resolve_content(lib, m, &NoProgress).unwrap();
    let inputs = strata.gguf_inputs_for(&sb, Some(m)).unwrap();
    let (dir, _) = strata.gguf_status_for(&sb, m).unwrap();
    std::fs::create_dir_all(dir.join("pack").join("tokenizer")).unwrap();
    for f in ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"] {
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    write_stamp(&dir, &inputs, &["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"].map(PathBuf::from)).unwrap();
}

/// The same, with the prepared result as well (a test that looks at the launch again after changing a file needs it).
pub(crate) fn plan_prepare_and_launch_with(lib: &Library, scratch: &Path, m: &ModelFiles) -> crate::Result<(PrepPlan, Prepared, LaunchSpec)> {
    plan_prepare_and_launch_with_opts(lib, scratch, m, &LaunchOptions::default())
}

/// The same with the person's own launch options: the plan, the prepare and the launch all read them, so a test of a
/// tuning choice sees what a start would really do with it (no engine runs).
pub(crate) fn plan_prepare_and_launch_with_opts(lib: &Library, scratch: &Path, m: &ModelFiles, opts: &LaunchOptions) -> crate::Result<(PrepPlan, Prepared, LaunchSpec)> {
    let strata = StrataAdapter::new(lib.clone());
    stamp_strata_gguf(lib, scratch, m);
    let plan = strata.resolve_inputs(strata.plan(m, opts)?, &NoProgress)?;
    assert!(plan.derived.is_none(), "the stamped folder is used, nothing is converted");
    assert!(plan.steps.iter().any(|s| s.contains("--ple-gguf")), "{:?}", plan.steps);
    let prepared = strata.prepare(&plan, &NoProgress)?;
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    Ok((plan, prepared, spec))
}

#[test]
fn a_single_file_gguf_without_a_ple_table_is_refused_at_plan_time_and_names_the_file() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let f = gguf(t.path(), "single.gguf", false, 1);
    let m = ModelFiles::from_gguf(&f).unwrap();
    assert_eq!(m.shards.len(), 1);
    let strata = StrataAdapter::new(lib.clone());
    // no panic, a coded refusal that names the file, before any conversion or any read of the model
    let e = strata.plan(&m, &LaunchOptions::default()).unwrap_err();
    let c = e.coded();
    assert_eq!(c.code, Code::StrataNoPleSource, "{e}");
    assert!(c.missing().is_empty(), "{:?}", c.missing());
    let file = c.params["file"].as_str().unwrap();
    assert!(file.ends_with("single-00002-of-00002.gguf"), "{file}");
    assert!(c.params["model"].as_str().unwrap().ends_with("single.gguf") && c.params["tensor"] == "per_layer_token_embd.weight");
    assert!(e.to_string().contains("single-00002-of-00002.gguf") && e.to_string().contains("Nothing is converted"), "{e}");
    assert!(!lib.root().join("derived").exists(), "nothing was written");
    // starting it gets the same answer instead of a panic
    let again = strata.prepare(&PrepPlan { engine: EngineId::Strata, model: m.clone(), options: Default::default(), build: strata.installed().remove(0), steps: vec![], extra_disk_bytes: 0, warnings: vec![], derived: None, write_cap: None, input_identity: None, native_pack: None }, &NoProgress);
    assert_eq!(again.unwrap_err().coded().code, Code::StrataNoPleSource);
    assert!(matches!(e, Error::Refused { .. }));
}

#[test]
fn a_user_chosen_ple_file_is_validated_and_passed_as_ple_gguf() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    // a single-file model with no table in its own file (issue #62)
    let f = gguf(t.path(), "single.gguf", false, 1);
    let m = ModelFiles::from_gguf(&f).unwrap();
    // the chosen file: a standalone PLE table that really holds the tensor
    let ple = ple_table_gguf(&t.path().join("chosen"), "Qwen4-35B-A3B-PLE-Q4.gguf", 1);
    assert_eq!(qwen4::gguf_ple_source_with(&m, Some(&ple)).unwrap(), Some(ple.clone()));
    assert_eq!(qwen4::validate_ple_file(&ple).unwrap(), ple);
    // plan + prepare + launch carry it as --ple-gguf, and the plan names it
    crate::qwen4_tests::stamp_strata_gguf(&lib, t.path(), &m);
    let strata = StrataAdapter::new(lib.clone());
    let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
    let plan = strata.resolve_inputs(strata.plan(&m, &opts).unwrap(), &NoProgress).unwrap();
    assert!(plan.steps.iter().any(|s| s.contains("Qwen4-35B-A3B-PLE-Q4.gguf") && s.contains("--ple-gguf")), "{:?}", plan.steps);
    assert_eq!(plan.options.ple_gguf, Some(ple.clone()));
    let prepared = strata.prepare(&plan, &NoProgress).unwrap();
    assert_eq!(prepared.artifacts.get("ple"), Some(&ple));
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    let args = run_args(&spec);
    assert_eq!(PathBuf::from(value_after(&args, "--ple-gguf")), ple, "{args:?}");
    // a chosen file without the tensor is refused at the plan, before anything is converted
    let bad = gguf(t.path(), "not-a-ple.gguf", false, 1);
    let e = strata.plan(&m, &LaunchOptions { ple_gguf: Some(bad.clone()), ..Default::default() }).unwrap_err();
    assert_eq!(e.coded().code, Code::StrataNoPleSource, "{e}");
    assert!(e.coded().missing().is_empty());
    assert!(e.to_string().contains("not-a-ple.gguf") && e.to_string().contains(qwen4::PLE_TENSOR), "{e}");
    // a missing chosen file is refused the same way
    let gone = t.path().join("gone.gguf");
    let e = strata.plan(&m, &LaunchOptions { ple_gguf: Some(gone), ..Default::default() }).unwrap_err();
    assert_eq!(e.coded().code, Code::StrataNoPleSource, "{e}");
    // a model whose own shard holds the tensor refuses a different or invalid explicit choice instead of ignoring it
    let holder = gguf(t.path(), "holder.gguf", true, 1);
    let m2 = ModelFiles::from_gguf(&holder).unwrap();
    assert_eq!(qwen4::gguf_ple_source_with(&m2, Some(&holder)).unwrap(), Some(holder));
    assert_eq!(qwen4::gguf_ple_source_with(&m2, Some(&bad)).unwrap_err().coded().code, Code::StrataNoPleSource);
    // without a choice the refusal names where the table usually is and the other-engine way out
    let e = strata.plan(&m, &LaunchOptions::default()).unwrap_err();
    let text = e.to_string();
    assert!(text.contains("last shard") && text.contains("another engine"), "{text}");
}

#[test]
fn a_single_file_gguf_that_holds_the_ple_table_is_passed_to_strata_as_its_ple_input() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let f = gguf(t.path(), "single.gguf", true, 1);
    let m = ModelFiles::from_gguf(&f).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), Some(f.clone()));
    let (_plan, spec) = plan_prepare_and_launch(&lib, t.path(), &m).unwrap();
    let args = run_args(&spec);
    assert_eq!(PathBuf::from(value_after(&args, "--ple-gguf")), f, "{args:?}");
    assert_eq!(PathBuf::from(value_after(&args, "--pack")).file_name().unwrap(), "pack");
}

#[test]
fn of_a_multi_part_set_the_part_that_holds_the_ple_table_is_the_ple_input() {
    let t = tempfile::tempdir().unwrap();
    // the layout of the verified set: the table is in the second part
    let dir = t.path().join("two");
    let p1 = gguf(&dir, "set-00001-of-00002.gguf", false, 1);
    let p2 = gguf(&dir, "set-00002-of-00002.gguf", true, 1);
    let m = ModelFiles::from_gguf(&p1).unwrap();
    assert_eq!(m.shards, vec![p1.clone(), p2.clone()]);
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), Some(p2.clone()));
    let lib = Library::new(t.path().join("lib"));
    let (plan, spec) = plan_prepare_and_launch(&lib, t.path(), &m).unwrap();
    let args = run_args(&spec);
    assert_eq!(PathBuf::from(value_after(&args, "--ple-gguf")), p2, "{args:?}");
    assert!(plan.steps.iter().any(|s| s.contains("set-00002-of-00002.gguf") && s.contains("--ple-gguf")), "{:?}", plan.steps);

    // not by position: a set whose first part holds the table gives the first part
    let dir = t.path().join("first");
    let q1 = gguf(&dir, "set-00001-of-00002.gguf", true, 1);
    let _q2 = gguf(&dir, "set-00002-of-00002.gguf", false, 1);
    let m = ModelFiles::from_gguf(&q1).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), Some(q1));
    // three parts, the table in the third
    let dir = t.path().join("three");
    gguf(&dir, "set-00001-of-00003.gguf", false, 1);
    gguf(&dir, "set-00002-of-00003.gguf", false, 1);
    let r3 = gguf(&dir, "set-00003-of-00003.gguf", true, 1);
    let m = ModelFiles::from_gguf(&dir.join("set-00001-of-00003.gguf")).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), Some(r3));
    // none of the parts has it
    let dir = t.path().join("none");
    gguf(&dir, "set-00001-of-00002.gguf", false, 1);
    gguf(&dir, "set-00002-of-00002.gguf", false, 1);
    let m = ModelFiles::from_gguf(&dir.join("set-00001-of-00002.gguf")).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap_err().coded().code, Code::StrataNoPleSource);
}

// ---- a model that has no per-layer table at all (issue #165) -----------------------------------------------------------------

#[test]
fn a_model_whose_header_declares_no_per_layer_table_needs_no_ple_source() {
    let t = tempfile::tempdir().unwrap();
    // the reporter's file: its header says qwen35 and it holds no per_layer_token_embd.weight at all
    let f = qwen35(t.path(), "Qwen3.8-27B-Heretic-Q4_K_M.gguf");
    let m = ModelFiles::from_gguf(&f).unwrap();
    assert_eq!(m.facts.architecture.as_deref(), Some("qwen35"));
    assert!(!m.facts.has_per_layer_token_embd);
    assert!(!qwen4::declares_ple(&m));
    // no table in any part and no chosen file: there is nothing to pass, and that is not a refusal
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), None);
    // a chosen file is still used, and is still validated (issue #62 unchanged)
    let ple = ple_table_gguf(&t.path().join("chosen"), "PLE-Q4.gguf", 1);
    assert_eq!(qwen4::gguf_ple_source_with(&m, Some(&ple)).unwrap(), Some(ple));
    let bad = gguf(t.path(), "not-a-ple.gguf", false, 1);
    assert_eq!(qwen4::gguf_ple_source_with(&m, Some(&bad)).unwrap_err().coded().code, Code::StrataNoPleSource);
    // the qwen4exp family really has the table, so a set of it without one is still refused
    let q4 = gguf(t.path(), "q4exp.gguf", false, 1);
    let m4 = ModelFiles::from_gguf(&q4).unwrap();
    assert!(qwen4::declares_ple(&m4));
    let e = qwen4::gguf_ple_source(&m4).unwrap_err();
    assert_eq!(e.coded().code, Code::StrataNoPleSource, "{e}");
}

#[test]
fn a_qwen35_model_is_planned_prepared_and_launched_without_a_ple_table() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let f = qwen35(t.path(), "Qwen3.8-27B-Heretic-Q4_K_M.gguf");
    let m = ModelFiles::from_gguf(&f).unwrap();
    // the converted files of a finished conversion are there, stamped for this model (nothing is converted here)
    stamp_strata_gguf(&lib, t.path(), &m);
    let strata = StrataAdapter::new(lib.clone());
    let plan = strata.resolve_inputs(strata.plan(&m, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
    assert!(plan.derived.is_none(), "the stamped folder is used, nothing is converted");
    assert!(!plan.steps.iter().any(|s| s.contains("--ple-gguf")), "{:?}", plan.steps);
    assert!(plan.steps.iter().any(|s| s.contains("qwen35")), "the plan says the header declares no table: {:?}", plan.steps);
    let prepared = strata.prepare(&plan, &NoProgress).unwrap();
    assert!(!prepared.artifacts.contains_key("ple"), "{:?}", prepared.artifacts.keys().collect::<Vec<_>>());
    let preset = strata.presets().remove(0);
    let hw = HardwareFacts::default();
    let args = run_args(&strata.launch_spec(&prepared, &preset, &hw));
    assert!(!args.iter().any(|a| a == "--ple-gguf"), "the launch passes no table: {args:?}");
    assert!(args.iter().any(|a| a == "--pack") && args.iter().any(|a| a == "--max-context"));
    // the dry run shows the very arguments the launch uses
    let preview = strata.launch_spec_preview(&prepared, &preset, &hw);
    assert_eq!(run_args(&preview.spec), args, "the dry run shows the launch's own arguments");
    // and a plan made again reads the same files: nothing about it depends on a table
    let again = strata.prepared_readonly(&plan).unwrap();
    assert_eq!(again.artifacts, prepared.artifacts);

    // the contrast: the same shape with a qwen4exp header and no table is still refused at plan time
    let q4 = gguf(t.path(), "q4exp.gguf", false, 1);
    let m4 = ModelFiles::from_gguf(&q4).unwrap();
    let e = strata.plan(&m4, &LaunchOptions::default()).unwrap_err();
    assert_eq!(e.coded().code, Code::StrataNoPleSource, "{e}");
}

#[test]
fn a_strata_native_pack_with_only_the_pack_in_its_parts_uses_the_ple_table_next_to_it() {
    let t = tempfile::tempdir().unwrap();
    let pack = t.path().join("m.strata");
    let m = ModelFiles { name: "m".into(), shards: vec![pack.clone()], total_bytes: 1, facts: Default::default(), companions: vec![] };
    assert_eq!(qwen4::native_ple(&m), t.path().join(qwen4::NATIVE_PLE.file_name()));
    let with = ModelFiles { shards: vec![pack, t.path().join("other-ple.gguf")], ..m };
    assert_eq!(qwen4::native_ple(&with), t.path().join("other-ple.gguf"));
}

// ---- the plan carries the identity of the files it was approved for -------------------------------------------------------------

/// The Qwen4 engines that convert from the model files, each with a build installed in `lib`.
fn converting_engines(lib: &Library, scratch: &Path) -> Vec<(&'static str, Box<dyn EngineAdapter>)> {
    strata_build(lib, scratch);
    poly_build(lib, scratch);
    vec![("Strata", Box::new(StrataAdapter::new(lib.clone()))), ("PolyStrata", Box::new(PolyStrataAdapter::new(lib.clone())))]
}

/// Another file of the same size takes the place of `f` (same name), with a modification time 30 seconds on.
fn replace_with_another_file_of_the_same_size(f: &Path, fill: u8) {
    let again = gguf(f.parent().unwrap(), f.file_name().unwrap().to_str().unwrap(), true, fill);
    assert_eq!(again, f);
    std::fs::File::options().write(true).open(f).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
}

/// Every file and folder below `dir`, as relative paths.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
            if p.is_dir() {
                walk(base, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

struct Events(std::sync::Mutex<Vec<crate::adapter::ProgressEvent>>);

impl crate::adapter::Progress for Events {
    fn event(&self, ev: crate::adapter::ProgressEvent) {
        self.0.lock().unwrap().push(ev);
    }
}

#[test]
fn a_plan_of_files_nobody_has_hashed_is_a_preview_and_prepare_refuses_it_until_it_is_resolved() {
    for engine in ["Strata", "PolyStrata"] {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let a = converting_engines(&lib, t.path()).into_iter().find(|(n, _)| *n == engine).unwrap().1;
        let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
        let plan = a.plan(&m, &LaunchOptions::default()).unwrap();
        let preview = plan.input_identity.clone().expect("a plan of these engines carries the identity of its files");
        assert!(!preview.hashed, "{engine}: nobody has read the content");
        // the real prepare entry refuses it, and reads and writes nothing
        let e = a.prepare(&plan, &NoProgress).unwrap_err();
        assert_eq!(e.coded().code, Code::PlanInputsUnresolved, "{engine}: {e}");
        assert!(e.coded().missing().is_empty() && e.coded().params["model"] == "m", "{engine}");
        assert!(!model_digest::cache_path(&lib).exists(), "{engine}: nothing was hashed by a refused prepare");
        // resolving reads the file once, where progress is shown, and gives the plan its content identity
        let log = Events(Default::default());
        let resolved = a.resolve_inputs(plan, &log).unwrap();
        let id = resolved.input_identity.clone().unwrap();
        let expected = if engine == "Strata" { qwen4::input_identity_with_ple(&lib, &m, None).unwrap() } else { qwen4::input_identity(&lib, &m) };
        assert!(id.hashed && id.id != preview.id && id == expected, "{engine}");
        assert!(log.0.lock().unwrap().iter().any(|e| e.task == "hash weights:shard-1" && e.message.as_deref().is_some_and(|m| m.contains("m.gguf") && m.contains("GB"))), "{engine}");
        // the plan is made again for the files as they are: a second resolve changes nothing
        assert_eq!(a.resolve_inputs(resolved.clone(), &NoProgress).unwrap().input_identity, resolved.input_identity, "{engine}");
        // and the write cap that was set on the plan stays
        let mut capped = resolved.clone();
        capped.write_cap = Some(123);
        assert_eq!(a.resolve_inputs(capped, &NoProgress).unwrap().write_cap, Some(123), "{engine}");
    }
}

#[test]
fn a_file_replaced_after_approval_is_refused_at_prepare_and_nothing_is_written() {
    for engine in ["Strata", "PolyStrata"] {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let a = converting_engines(&lib, t.path()).into_iter().find(|(n, _)| *n == engine).unwrap().1;
        let f = gguf(t.path(), "m.gguf", true, 1);
        let m = model_of(vec![f.clone()]);
        // the plan the user approves: its files hashed, its identity in it
        let approved = a.resolve_inputs(a.plan(&m, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
        assert!(approved.input_identity.as_ref().unwrap().hashed);
        let before = std::fs::read(model_digest::cache_path(&lib)).unwrap();
        let tree_before = tree(&lib.root().join("derived"));
        // another file of the same size takes the place of the model after the approval
        replace_with_another_file_of_the_same_size(&f, 2);
        let e = a.prepare(&approved, &NoProgress).unwrap_err();
        let c = e.coded();
        assert_eq!(c.code, Code::PlanInputChanged, "{engine}: {e}");
        assert!(c.missing().is_empty() && c.params["model"] == "m", "{engine}");
        assert!(matches!(e, Error::Refused { .. }), "{engine}");
        // it did not hash the new file, look up a folder for it, or write anything
        assert_eq!(std::fs::read(model_digest::cache_path(&lib)).unwrap(), before, "{engine}");
        assert_eq!(tree(&lib.root().join("derived")), tree_before, "{engine}: nothing was written");
        // planning again shows what the files are now, and that plan is a new approval
        let again = a.resolve_inputs(a.plan(&m, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
        assert_ne!(again.input_identity, approved.input_identity, "{engine}");
        assert_eq!(qwen4::check_approved_inputs(&lib, &again).map_err(|e| e.to_string()), Ok(()), "{engine}");
    }
}

#[test]
fn only_an_identity_of_content_can_be_approved_and_it_is_compared_with_content_only() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let strata = StrataAdapter::new(lib.clone());
    strata_build(&lib, t.path());
    let f = gguf(t.path(), "m.gguf", true, 1);
    let m = model_of(vec![f.clone()]);
    // a preview (path, size, time) cannot be approved, not even against the same preview: it cannot tell a replaced file from the
    // one that was shown
    let preview = strata.plan(&m, &LaunchOptions::default()).unwrap();
    let shown = preview.input_identity.clone().unwrap();
    assert!(!shown.hashed && !shown.approvable());
    assert_eq!(qwen4::check_against_approved(&shown, &strata.plan(&m, &LaunchOptions::default()).unwrap()).unwrap_err().coded().code, Code::PlanInputsUnresolved);
    assert!(!shown.same_inputs(&shown));
    // it is resolved: the digests are not the preview, and the approval of a preview is not an approval of them
    let resolved = strata.resolve_inputs(preview, &NoProgress).unwrap();
    assert_eq!(qwen4::check_against_approved(&shown, &resolved).unwrap_err().coded().code, Code::PlanInputsUnresolved);
    // approved as digests: the same files agree, another file does not
    let shown_hashed = resolved.input_identity.clone().unwrap();
    assert!(shown_hashed.approvable() && shown_hashed.same_inputs(&shown_hashed));
    assert!(qwen4::check_against_approved(&shown_hashed, &resolved).is_ok());
    replace_with_another_file_of_the_same_size(&f, 2);
    // planned again, the new file is a preview: it is not the approved content (and not content at all yet)
    let fresh = strata.plan(&m, &LaunchOptions::default()).unwrap();
    assert!(!fresh.input_identity.as_ref().unwrap().hashed);
    assert_eq!(qwen4::check_against_approved(&shown_hashed, &fresh).unwrap_err().coded().code, Code::PlanInputChanged);
    // a plan with no identity at all cannot be held to one
    let mut bare = fresh.clone();
    bare.input_identity = None;
    assert_eq!(qwen4::check_against_approved(&shown_hashed, &bare).unwrap_err().coded().code, Code::PlanInputsUnresolved);
    // read, it is digests against digests, and they differ
    let other = strata.resolve_inputs(fresh, &NoProgress).unwrap();
    assert_eq!(qwen4::check_against_approved(&shown_hashed, &other).unwrap_err().coded().code, Code::PlanInputChanged);
}

#[test]
fn a_copy_with_an_older_time_and_an_old_manifest_digest_is_not_trusted_by_the_plan() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let strata = StrataAdapter::new(lib.clone());
    let sb = strata_build(&lib, t.path());
    let f = gguf(t.path(), "m.gguf", true, 1);
    let m = model_of(vec![f.clone()]);
    // the first file was converted: its folder is stamped for its digest, and a manifest lists that digest for the file
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let old = model_digest::known(&lib, &f).unwrap();
    let inputs = strata.gguf_inputs_for(&sb, Some(&m)).unwrap();
    let (old_dir, _) = strata.gguf_status_for(&sb, &m).unwrap();
    stamp(&old_dir, &inputs, "trunk40.gguf");
    assert!(strata.gguf_status_for(&sb, &m).unwrap().1.usable());
    plinth_core::manifest::Variant {
        schema: plinth_core::manifest::MANIFEST_SCHEMA,
        id: "m".into(),
        family: "m".into(),
        variant: plinth_core::manifest::VariantTag::Custom,
        name: "m".into(),
        engines: vec![],
        files: vec![plinth_core::manifest::ManifestFile { path: "m.gguf".into(), role: plinth_core::manifest::Role::Weights, size: std::fs::metadata(&f).unwrap().len(), sha256: old.clone(), shared: false }],
    }
    .save(&t.path().join(plinth_runtime::library::MANIFEST_FILE))
    .unwrap();
    // a copy of another file of the same size takes its place, with a time older than everything above
    gguf(t.path(), "m.gguf", true, 2);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(86_400)).unwrap();
    // the old digest is not taken for the file: its plan is a preview, which prepare refuses until the file is read
    let plan = strata.plan(&m, &LaunchOptions::default()).unwrap();
    assert!(!plan.input_identity.as_ref().unwrap().hashed);
    assert_eq!(strata.prepare(&plan, &NoProgress).unwrap_err().coded().code, Code::PlanInputsUnresolved);
    // read, it is the new content, and the stamped folder of the old file is not its folder
    let plan = strata.resolve_inputs(plan, &NoProgress).unwrap();
    let new = model_digest::known(&lib, &f).unwrap();
    assert_ne!(new, old);
    assert_eq!(new, plinth_core::hash::sha256_bytes(&std::fs::read(&f).unwrap()));
    let d = plan.derived.expect("a folder for this content does not exist");
    assert_eq!(d.state, "missing");
    assert_ne!(d.dir, old_dir);
}

// ---- the PLE table is the tensor of that exact name -------------------------------------------------------------------------

#[test]
fn an_earlier_part_with_only_a_same_prefix_tensor_does_not_hide_the_later_part_that_has_the_real_one() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path().join("set");
    let p1 = gguf_with(&dir, "set-00001-of-00002.gguf", &["per_layer_token_embd_scale.weight", "per_layer_token_embd.bias"], 1);
    let p2 = gguf_with(&dir, "set-00002-of-00002.gguf", &["per_layer_token_embd.weight"], 1);
    assert!(!crate::gguf::read_facts(&p1).unwrap().has_per_layer_token_embd, "a tensor whose name only starts the same way is not the table");
    assert!(crate::gguf::read_facts(&p2).unwrap().has_per_layer_token_embd);
    let m = ModelFiles::from_gguf(&p1).unwrap();
    assert_eq!(m.shards, vec![p1.clone(), p2.clone()]);
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), Some(p2));
    assert!(m.facts.has_per_layer_token_embd);
    // and a file that has only the look-alike has no PLE source at all
    let only = gguf_with(&t.path().join("only"), "only.gguf", &["per_layer_token_embd_scale.weight"], 1);
    let m = ModelFiles::from_gguf(&only).unwrap();
    assert!(!m.facts.has_per_layer_token_embd);
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap_err().coded().code, Code::StrataNoPleSource);
}

// ---- reference-only figures need proven content ------------------------------------------------------------------------------

#[test]
fn only_files_whose_content_is_proven_get_the_exact_write_size_and_the_reference_floor() {
    use crate::write_estimate::{is_verified, preview};
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    let with_arch = |m: &ModelFiles| {
        let mut m = m.clone();
        m.facts.architecture = Some("qwen4exp".into());
        m
    };
    let (v, o, u) = (with_arch(&s.verified), with_arch(&s.other), with_arch(&s.unhashed));
    assert!(is_verified(&lib, &v));
    assert!(!is_verified(&lib, &o) && !is_verified(&lib, &u), "the sizes alone are not the verified set");
    for engine in [EngineId::Strata, EngineId::Basalt, EngineId::Polystrata] {
        let exact = preview(&lib, engine, &v).unwrap();
        assert!(exact.exact, "{engine:?}");
        for (what, m) in [("same sizes, another content", &o), ("same sizes, content not looked at", &u)] {
            let e = preview(&lib, engine, m).unwrap();
            assert!(!e.exact, "{engine:?} {what}: an estimate, not the measured size");
            assert_ne!(e.bytes, exact.bytes, "{engine:?} {what}");
        }
    }
    // the measured sizes of the reference conversion are for the proven content only
    assert_eq!(crate::write_estimate::strata_gguf_steps(&lib, &v), (crate::write_estimate::STRATA_VERIFIED, true));
    assert_ne!(crate::write_estimate::strata_gguf_steps(&lib, &o).0, crate::write_estimate::STRATA_VERIFIED);
    // after the unhashed files were read and found to be the published ones, they are the verified set
    for (f, pin) in s.unhashed.shards.iter().zip(GGUF_SHARDS.iter()) {
        model_digest::record(&lib, f, pin.sha256, Origin::Local).unwrap();
    }
    assert!(is_verified(&lib, &u));
}
// ---- a source that is replaced between the plan and the steps --------------------------------------------------------------

#[cfg(windows)]
mod conversion {
    use super::*;
    use crate::convert::{self, Accept, Job, Step};
    use plinth_core::fingerprint::{Inputs, SourceInput};

    fn step(name: &'static str, script: &str, out: &'static str) -> Step {
        Step {
            name,
            label: format!("step {name}"),
            program: PathBuf::from("cmd.exe"),
            args: vec!["/C".into(), script.replace("{out}", &format!("{{work}}\\{out}"))],
            env: vec![],
            est_bytes: 10,
            outputs: vec![out],
            accept: Accept::ExitZero,
            script: None,
            native: None,
        }
    }

    fn job_for(lib: &Library, m: &ModelFiles, steps: Vec<Step>, required: Vec<&'static str>) -> Job {
        Job {
            engine: EngineId::Strata,
            kind: "gguf",
            inputs: Inputs { engine_id: "strata".into(), engine_version: "t 1".into(), format_version: 1, prep_flags: vec!["x".into()], sources: qwen4::conversion_sources(lib, m).into_iter().chain([SourceInput::new("tool:t", "ab".repeat(32))]).collect() },
            steps,
            required,
            sources: qwen4::conversion_files(lib, m),
            write_exact: false,
        verify: None,
        }
    }

    #[test]
    fn a_conversion_refuses_content_nobody_has_hashed() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
        let j = job_for(&lib, &m, vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("has not been hashed"), "{e}");
        assert!(!j.partial_dir(&lib).unwrap().exists() && !j.final_dir(&lib).unwrap().exists(), "nothing was written");
        assert_eq!(convert::plan(&lib, &j).unwrap().state, "missing");
    }

    #[test]
    fn a_source_replaced_between_the_plan_and_the_run_is_not_read() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let f = gguf(t.path(), "m.gguf", true, 1);
        let m = model_of(vec![f.clone()]);
        qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
        let ran = t.path().join("ran.txt");
        let j = job_for(&lib, &m, vec![step("one", &format!("echo x> {} & echo a> {{out}}", ran.display()), "a.txt")], vec!["a.txt"]);
        // another file takes the place of the model between the plan and the run
        gguf(t.path(), "m.gguf", true, 2);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(later).unwrap();
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("planned for") && e.contains("replaced or changed"), "{e}");
        assert!(!ran.exists(), "no step ran");
        assert!(!j.final_dir(&lib).unwrap().exists());
    }

    #[test]
    fn a_source_replaced_while_the_steps_run_is_caught_before_the_next_step_reads_it() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let f = gguf(t.path(), "m.gguf", true, 1);
        let m = model_of(vec![f.clone()]);
        qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
        let ran = t.path().join("second-ran.txt");
        // the first step overwrites the model file (a program that writes where it should only read)
        let first = step("one", &format!("echo changed> {} & echo a> {{out}}", f.display()), "a.txt");
        let second = step("two", &format!("echo x> {} & echo b> {{out}}", ran.display()), "b.txt");
        let j = job_for(&lib, &m, vec![first, second], vec!["a.txt", "b.txt"]);
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("planned for") || e.contains("SHA-256"), "{e}");
        assert!(!ran.exists(), "the second step did not read the replaced file");
        assert!(!j.final_dir(&lib).unwrap().exists(), "no stamp for content that is not what was planned");
    }

    #[test]
    fn the_hashing_of_a_source_is_reported_where_conversion_steps_are_shown() {
        use std::sync::Mutex;
        struct Log(Mutex<Vec<crate::adapter::ProgressEvent>>);
        impl crate::adapter::Progress for Log {
            fn event(&self, ev: crate::adapter::ProgressEvent) {
                self.0.lock().unwrap().push(ev);
            }
        }
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
        let log = Log(Mutex::new(vec![]));
        qwen4::resolve_content(&lib, &m, &log).unwrap();
        let ev = log.0.lock().unwrap();
        let e = ev.first().expect("an event before the first byte is read");
        assert_eq!(e.task, "hash weights:shard-1");
        assert!(e.total_bytes.is_some_and(|n| n > 0) && e.message.as_deref().is_some_and(|m| m.contains("SHA-256") && m.contains("m.gguf") && m.contains("GB")), "{e:?}");
    }
}

// ---- the native Strata pack's tokenizer is a conversion like the others ----------------------------------------------------

/// The tokenizer conversion of a native pack goes through the executor that holds every conversion to the approved write cap, the
/// free-space reserve and the disk budget, and the plan says it needs a conversion (so it is asked for like any other).
///
/// The converter is a stand-in `strata_tokenizer.py` that writes a sparse `tokenizer.json` of the size in `size.txt` next to
/// the tokenizer files, run by a real Python: `PLINTH_TEST_PYTHON`, else `python` or `py` on the PATH; with none the tests say so
/// and pass. Nothing reads a model.
mod native_tokenizer {
    use super::*;
    use crate::convert;

    const FAKE_TOKENIZER_PY: &str = "import os, pathlib\n\ndef extract_hf(s, o, pre=None):\n    n = int((pathlib.Path(s) / 'size.txt').read_text())\n    d = pathlib.Path(o) / 'tokenizer'\n    d.mkdir(parents=True, exist_ok=True)\n    with open(d / 'tokenizer.json', 'wb') as f:\n        f.truncate(n)\n";

    fn python() -> Option<PathBuf> {
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
            candidates.push(p);
        }
        candidates.extend(["python".to_string(), "py".to_string()]);
        plinth_runtime::dialogs::no_system_error_dialogs();
        candidates.into_iter().find(|c| std::process::Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)).map(PathBuf::from)
    }

    struct Fx {
        _t: tempfile::TempDir,
        lib: Library,
        strata: StrataAdapter,
        model: ModelFiles,
    }

    impl Fx {
        /// The plan an approval is made of: the pack and the PLE table are read once (with progress), so the plan's identity is of
        /// content instead of a preview, and planning again names the files as they are now. The CLI and the desktop do exactly this
        /// before they show a plan for approval, and nothing is carried out for a plan that was not (see
        /// [`the_plan_of_a_native_pack_carries_the_identity_of_its_files_and_prepare_holds_them_to_it`]).
        fn plan_for_approval(&self) -> PrepPlan {
            let plan = self.strata.plan(&self.model, &LaunchOptions::default()).unwrap();
            let resolved = self.strata.resolve_inputs(plan, &NoProgress).unwrap();
            assert!(resolved.input_identity.as_ref().is_some_and(|i| i.hashed), "the read makes the identity one of content");
            resolved
        }
    }

    /// A library with a fake Strata build whose Python is `python`, and a native pack whose tokenizer converts to `tokenizer_bytes`.
    fn fixture(python: &Path, tokenizer_bytes: u64) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let scratch = t.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        install(&lib, &scratch, EngineId::Strata, "0.1.74", "strata-q4-lite.exe", &["strata_tokenizer.py"]);
        let ej = lib.build_dir(EngineId::Strata, "0.1.74-cuda13").join("engine.json");
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&ej).unwrap()).unwrap();
        v["components"]["python"] = serde_json::json!(python.to_string_lossy());
        std::fs::write(&ej, v.to_string()).unwrap();
        std::fs::write(scratch.join("ctl-strata").join("tools").join("strata_tokenizer.py"), FAKE_TOKENIZER_PY).unwrap();
        // the pack, its PLE table and the four tokenizer files
        let dir = t.path().join("model");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("m.strata");
        std::fs::write(&pack, b"pack").unwrap();
        let ple = dir.join(qwen4::NATIVE_PLE.file_name());
        std::fs::write(&ple, b"ple").unwrap();
        let companions: Vec<PathBuf> = qwen4::NATIVE_TOKENIZER
            .iter()
            .map(|p| {
                let f = dir.join("tokenizer").join(p.file_name());
                std::fs::write(&f, format!("tokenizer file {}", p.file_name())).unwrap();
                f
            })
            .collect();
        std::fs::write(dir.join("tokenizer").join("size.txt"), tokenizer_bytes.to_string()).unwrap();
        let model = ModelFiles { name: "m".into(), shards: vec![pack, ple], total_bytes: 7, facts: Default::default(), companions };
        let strata = StrataAdapter::new(lib.clone());
        Fx { _t: t, lib, strata, model }
    }

    fn cap_code(e: &Error) -> Code {
        e.coded().code
    }

    /// What a folder holds (relative path and size), sorted: what a run added there.
    fn tree_of(dir: &Path) -> Vec<(String, u64)> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, u64)>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                let m = e.metadata().unwrap();
                if m.is_dir() {
                    walk(base, &p, out);
                } else {
                    out.push((p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), m.len()));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn a_native_pack_without_its_converted_tokenizer_plans_a_conversion_that_asks_for_approval() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 3_000_000);
        let plan = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        // `derived` is what the desktop's start check and the CLI's cap read: without it the conversion would not be asked for
        let d = plan.derived.as_ref().expect("a missing tokenizer is a conversion with a plan of its own");
        assert_eq!(d.state, "missing");
        assert!(!d.write_exact, "no size of the tokenizer was measured exactly: it is an estimate");
        let read: u64 = fx.model.companions.iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();
        assert_eq!(d.needs_bytes, read * 3 + (16 << 20), "an upper bound from the files it reads");
        assert_eq!(plan.extra_disk_bytes, d.needs_bytes);
        assert!(plan.steps.iter().any(|s| s.contains("approval") || s.contains("Conversion step")), "{:?}", plan.steps);
        // once it is converted and stamped the plan has nothing to ask
        let dir = convert::run_capped(&fx.lib, &fx.strata.native_tokenizer_job(&plan.build, &fx.model).unwrap(), &NoProgress, Some(d.needs_bytes + convert::CAP_SLACK)).unwrap();
        assert!(dir.join("tokenizer").join("tokenizer.json").is_file());
        let again = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        assert!(again.derived.is_none() && again.extra_disk_bytes == 0, "{again:?}");
    }

    #[test]
    fn a_ready_plan_whose_derived_folder_disappeared_is_reported_read_only_and_nothing_is_created() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 3_000_000);
        // the tokenizer is converted, so the plan is ready and a preview looks the files up without a conversion
        let missing = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        let d = missing.derived.clone().expect("a conversion to run once");
        convert::run_capped(&fx.lib, &fx.strata.native_tokenizer_job(&missing.build, &fx.model).unwrap(), &NoProgress, Some(d.needs_bytes + convert::CAP_SLACK)).unwrap();
        // the plan a person approves: its pack and PLE table are read (they are small here) before the files are looked up
        let plan = fx.plan_for_approval();
        assert!(plan.derived.is_none() && plan.input_identity.as_ref().is_some_and(|i| i.hashed), "ready, and its identity is of content");
        let prepared = fx.strata.prepared_readonly(&plan).unwrap();
        assert!(prepared.artifacts["tokenizer"].join("tokenizer.json").is_file());
        // the folder disappears between the plan and the lookup a preview makes: reported, and nothing is made (no folder, no lock).
        // Only the converted folder goes: the library's digest record (`derived/.model-digests.json`) lives beside it, and the files of
        // the model are unchanged, so the plan is still the one the person approved.
        std::fs::remove_dir_all(&d.dir).unwrap();
        let before = tree_of(&fx.lib.root().join("derived"));
        let e = fx.strata.prepared_readonly(&plan).unwrap_err().to_string();
        assert!(e.contains("has to be made once") && e.contains(&d.dir.display().to_string()), "the refusal names what is missing: {e}");
        assert!(!d.dir.exists(), "a preview makes nothing, not even the folder");
        assert!(!PathBuf::from(format!("{}.partial", d.dir.display())).exists(), "no work folder either");
        assert_eq!(tree_of(&fx.lib.root().join("derived")), before, "nothing was added to the library's derived folder");
    }

    #[test]
    fn a_small_write_cap_stops_the_native_tokenizer_and_nothing_is_stamped() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 5_000_000);
        let mut plan = fx.plan_for_approval();
        plan.write_cap = Some(1_000_000);
        let e = fx.strata.prepare(&plan, &NoProgress).unwrap_err();
        assert_eq!(cap_code(&e), Code::ConvertWriteCapReached, "{e}");
        assert_eq!(e.coded().params["cap"], 1_000_000u64);
        assert!(e.coded().params["written"].as_u64().unwrap() >= 5_000_000, "{:?}", e.coded().params);
        let (_, st) = crate::derived::lookup(&fx.lib, EngineId::Strata, "native-tokenizer", &StrataAdapter::tokenizer_inputs_for(&plan.build, Some(&fx.model)).unwrap()).unwrap();
        assert!(matches!(st, plinth_core::fingerprint::Status::Missing), "not stamped, so not used");
        // approving enough continues: the same plan with a cap that holds the tokenizer converts it
        plan.write_cap = Some(5_000_000 + convert::CAP_SLACK);
        let prepared = fx.strata.prepare(&plan, &NoProgress).unwrap();
        assert!(prepared.artifacts["tokenizer"].join("tokenizer.json").is_file());
    }

    #[test]
    fn the_global_disk_budget_applies_to_the_native_tokenizer() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 50_000_000);
        let plan = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        let job = fx.strata.native_tokenizer_job(&plan.build, &fx.model).unwrap();
        // a budget below the estimate is refused before anything runs
        let small = plinth_runtime::budget::Budget::new(fx.lib.root(), 1_000_000);
        let e = convert::run_with_budget(&fx.lib, &job, &NoProgress, Some(&small)).unwrap_err().to_string();
        assert!(e.contains("budget") || e.contains("Budget"), "{e}");
        assert!(!job.partial_dir(&fx.lib).unwrap().exists());
        // a budget that holds the estimate (about 17 MB) but not what the program really writes (50 MB) stops the program
        let tight = plinth_runtime::budget::Budget::new(fx.lib.root(), 20_000_000);
        let e = convert::run_with_budget(&fx.lib, &job, &NoProgress, Some(&tight)).unwrap_err().to_string();
        assert!(e.contains("exceeded while writing"), "{e}");
        assert!(!job.final_dir(&fx.lib).unwrap().exists());
    }

    #[test]
    fn a_drive_below_the_reserve_stops_the_native_tokenizer_too() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 3_000_000);
        let plan = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        let job = fx.strata.native_tokenizer_job(&plan.build, &fx.model).unwrap();
        // a drive that has 10 MB less than the files in the folder take: the 1.5 GB reserve cannot be kept
        let limits = convert::WriteLimits::default().with_free_space(|_| Some(10_000_000));
        let e = convert::run_with_limits(&fx.lib, &job, &NoProgress, None, &limits).unwrap_err();
        assert!(e.to_string().contains("Not enough free space"), "{e}");
        assert!(!job.final_dir(&fx.lib).unwrap().exists());
    }
    #[test]
    fn the_plan_of_a_native_pack_carries_the_identity_of_its_files_and_prepare_holds_them_to_it() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let fx = fixture(&py, 1_000_000);
        // the plan alone: the four tokenizer files are read (they are small), but the pack and the PLE table have no digest yet,
        // so the identity is a preview. It is the read before the approval (`resolve_inputs`) that makes it content.
        let plan = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        let shown = plan.input_identity.clone().expect("a native plan carries the identity of its files");
        assert!(!shown.hashed, "the pack and the PLE table are read once before the plan is approved, not in it");
        // a plan with no identity of content is not carried out: nothing is converted
        let mut bare = plan.clone();
        bare.input_identity = None;
        bare.write_cap = Some(1 << 30);
        let e = fx.strata.prepare(&bare, &NoProgress).unwrap_err();
        assert_eq!(cap_code(&e), Code::PlanInputsUnresolved, "{e}");
        let mut preview = plan.clone();
        preview.input_identity = Some(identity_of(shown.id.clone(), false));
        preview.write_cap = Some(1 << 30);
        assert_eq!(cap_code(&fx.strata.prepare(&preview, &NoProgress).unwrap_err()), Code::PlanInputsUnresolved);
        let job = fx.strata.native_tokenizer_job(&plan.build, &fx.model).unwrap();
        assert!(!job.partial_dir(&fx.lib).unwrap().exists() && !job.final_dir(&fx.lib).unwrap().exists(), "nothing was converted");
        // read once, with progress, the plan is of content: the pack, the PLE table and the tokenizer files
        let events = Events(Default::default());
        let resolved = fx.strata.resolve_inputs(plan.clone(), &events).unwrap();
        let id = resolved.input_identity.clone().unwrap();
        assert!(id.hashed);
        let tasks: Vec<String> = events.0.lock().unwrap().iter().map(|e| e.task.clone()).collect();
        assert!(tasks.iter().any(|t| t == "hash weights:shard-1") && tasks.iter().any(|t| t == "hash weights:shard-2"), "each of the two large files is read: {tasks:?}");
        let sizes: Vec<Option<u64>> = events.0.lock().unwrap().iter().map(|e| e.total_bytes).collect();
        assert!(sizes.iter().all(Option::is_some) && sizes.iter().flatten().all(|n| *n > 0), "the read says how big each file is: {sizes:?}");
        // the same identity without a plan at all: it belongs to the files
        assert_eq!(qwen4::native_input_identity(&fx.lib, &fx.model).unwrap(), id);
        assert_eq!(qwen4::identity_now(&fx.lib, &fx.model).unwrap(), id);
        // a tokenizer file replaced after the approval: refused, and the plan says to plan again
        let mut approved = resolved.clone();
        approved.write_cap = Some(1 << 30);
        std::fs::write(&fx.model.companions[0], b"another template").unwrap();
        let e = fx.strata.prepare(&approved, &NoProgress).unwrap_err();
        assert_eq!(cap_code(&e), Code::PlanInputChanged, "{e}");
        assert!(!fx.lib.root().join("derived").join("strata").exists() || std::fs::read_dir(fx.lib.root().join("derived").join("strata")).unwrap().next().is_none(), "nothing was converted");
        // planning again shows the files as they are now, and that plan converts
        let mut again = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        assert_ne!(again.input_identity, approved.input_identity);
        assert_eq!(qwen4::check_against_approved(&id, &again).unwrap_err().coded().code, Code::PlanInputChanged);
        again.write_cap = Some(1 << 30);
        assert!(fx.strata.prepare(&again, &NoProgress).unwrap().artifacts["tokenizer"].join("tokenizer.json").is_file());
    }

    fn identity_of(id: String, hashed: bool) -> crate::types::InputIdentity {
        crate::types::InputIdentity { id, hashed }
    }
}

// ---- a native pack's approval covers the pack and the PLE it starts from ------------------------------------------------------
//
// The tokenizer files are small and read at every plan; the `.strata` pack and the PLE table are large and named by Plinth's own
// digest records (read once, then trusted while size and modification time stay the same, as for a GGUF model). A pack or a PLE
// replaced after the approval is `plan_input_changed` at prepare and at the host's start, even though the tokenizer is untouched.
mod native_pack_approval {
    use super::*;

    #[test]
    fn only_the_pinned_pack_has_a_family_name_of_plinths_own() {
        let pinned = crate::qwen4::NATIVE_PACK;
        assert_eq!(crate::qwen4::native_family_name_of(pinned.name, pinned.size), Some("qwen4-35b-a3b-compact"));
        assert_eq!(crate::qwen4::native_family_name_of(pinned.name, pinned.size + 1), None, "same name, other size");
        assert_eq!(crate::qwen4::native_family_name_of("Qwen4-35B-A3B-Compact.strata", pinned.size), None, "same size, other name");
    }
    use crate::adapter::ProgressEvent;
    use crate::gateway::{Gateway, GatewayConfig};
    use crate::host::EngineHost;
    use crate::supervisor::StartOptions;
    use std::sync::Arc;

    struct Fx {
        _t: tempfile::TempDir,
        lib: Library,
        model: ModelFiles,
        strata: StrataAdapter,
    }

    /// A library with a Strata build and a native pack (its PLE table and four tokenizer files next to it), and the tokenizer
    /// already converted and stamped so that `prepare` has nothing to run (this module needs no Python).
    fn fixture() -> Fx {
        fixture_with("0.1.74")
    }

    /// [`fixture`] with a Strata build of `version` (the engine record a plan is made against).
    /// [`fixture_with`] with a chosen pack file name (for renamed builds such as SC117's Balanced-v3-abliterated).
    fn fixture_with_pack(version: &str, pack_name: &str) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let scratch = t.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let build = install(&lib, &scratch, EngineId::Strata, version, "strata-q4-lite.exe", &crate::strata::GGUF_TOOLS);
        let dir = t.path().join("model");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join(pack_name);
        std::fs::write(&pack, b"pack of a native model").unwrap();
        // the PLE table is a GGUF file: `native_model` reads its tensor list
        gguf(&dir, crate::qwen4::NATIVE_PLE.file_name(), true, 1);
        for p in crate::qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("{} template", p.file_name())).unwrap();
        }
        let model = crate::strata::native_model(&pack).unwrap();
        let strata = StrataAdapter::new(lib.clone());
        let inputs = StrataAdapter::tokenizer_inputs_for(&build, Some(&model)).unwrap();
        let (tdir, st) = crate::derived::lookup(&lib, EngineId::Strata, "native-tokenizer", &inputs).unwrap();
        assert!(matches!(st, plinth_core::fingerprint::Status::Missing));
        stamp(&tdir, &inputs, "tokenizer/tokenizer.json");
        Fx { _t: t, lib, model, strata }
    }

    /// [`fixture_with_pack`] with the short test pack name `m.strata`.
    fn fixture_with(version: &str) -> Fx {
        fixture_with_pack(version, "m.strata")
    }

    /// The plan the user approves: the pack and the PLE read once (with progress), and the plan made for them.
    fn approve(fx: &Fx) -> PrepPlan {
        let plan = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap();
        let mut resolved = fx.strata.resolve_inputs(plan, &NoProgress).unwrap();
        resolved.input_identity.as_ref().unwrap().hashed.then_some(()).expect("the approval is of content");
        resolved.write_cap = Some(1 << 30);
        resolved
    }

    /// The run config of the launch this fixture's approved plan prepares: what the control server would read, and the prepared
    /// start the report is written from.
    fn run_config_of(fx: &Fx) -> (serde_json::Value, crate::types::Prepared) {
        let prepared = fx.strata.prepare(&approve(fx), &NoProgress).unwrap();
        let preset = fx.strata.presets().remove(0);
        let spec = fx.strata.launch_spec(&prepared, &preset, &crate::hardware::HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").expect("the run config is in the launch");
        (serde_json::from_str(&file.contents).unwrap(), prepared)
    }

    /// Makes the engine of `fx`'s Strata build say `vision=1`, the way a probe of it would: a valid `plinth-caps.json` beside its
    /// `engine.json` (the exe of these fixtures is a stub that does not run, so no probe can be made here).
    fn engine_says_vision(fx: &Fx, version: &str) {
        engine_and_control_say(fx, version, crate::caps::Tri::Yes);
    }

    /// [`engine_says_vision`], and the build's control has been asked about the pack too: `kept` is its answer (it keeps `--vision`, or it
    /// drops it). A Yes also names the pack the way the control reads it, as the real test does.
    fn engine_and_control_say(fx: &Fx, version: &str, kept: crate::caps::Tri) {
        engine_and_control_say_family(fx, version, kept, Some("qwen4-35b-a3b-compact"));
    }

    /// [`engine_and_control_say`] with the control's own family name for the pack (e.g. `qwen4-35b-a3b-balanced`).
    fn engine_and_control_say_family(fx: &Fx, version: &str, kept: crate::caps::Tri, family: Option<&str>) {
        use crate::caps::record::{self, ControlRecord, Key, ModelRecord, Now, Observation, Record};
        use crate::caps::{Cap, Evidence, Tri};
        let build = crate::engine_build::installed_builds(&fx.lib, EngineId::Strata).into_iter().next().unwrap();
        // every engine folder Plinth recognises has the package's own manifest; the control is shown this file
        std::fs::write(build.root.join("engine-component.json"), format!(r#"{{"version":"{version}","files":[]}}"#)).unwrap();
        let now = Now::of(&build, &mut Vec::new()).unwrap();
        let key = Key { exe_sha256: "ab".repeat(32), exe_size: now.exe_size, exe_mtime_ns: now.exe_mtime_ns, control_digest: None };
        let control = ControlRecord { state: "ran".into(), python: Some("3.12".into()), error: None, files: Vec::new() };
        let mut rec = Record::new(key, control);
        rec.observations.push(Observation {
            cap: Cap::NativeVision,
            state: Tri::Yes,
            evidence: Evidence::EngineSaid { probe: "strata-q4-lite.exe --features".into(), line: format!("features vision=1 mtp=1 loop=1 parallel=1 serve=1 version={version}") },
            at: "2026-12-08T00:00:00.000Z".into(),
        });
        let pack = fx.model.first();
        let meta = std::fs::metadata(pack).unwrap();
        let (size, mtime_ns) = (meta.len(), record::mtime_ns(&meta));
        let mut raw = std::collections::BTreeMap::new();
        if kept == Tri::Yes {
            if let Some(name) = family {
                raw.insert(crate::caps::probe::FAMILY_NAME_KEY.to_string(), name.to_string());
            }
        }
        let output = if kept == Tri::Yes {
            format!("--vision kept (model_name {})", family.unwrap_or("m"))
        } else {
            "--vision dropped (model_name m)".to_string()
        };
        let at = "2026-12-08T00:00:00.000Z".to_string();
        let model = ModelRecord {
            file: pack.file_name().unwrap().to_string_lossy().into_owned(),
            size,
            mtime_ns,
            backend: build.build.backend.as_str().to_string(),
            asked: false,
            why: Some("the stub exe does not run".into()),
            observations: vec![Observation {
                cap: Cap::NativeVisionKeptByControl,
                state: kept,
                evidence: Evidence::ControlSaid { function: "serve.qwen4_kind.extra_args".into(), input: "model_name, args --model <pack> --vision <file>".into(), output: output.into() },
                at: at.clone(),
            }],
            raw,
            at,
        };
        rec.models.insert(crate::caps::probe::model_id(&fx.lib, pack, size, mtime_ns), model);
        record::write(&build.root, &rec).unwrap();
    }
    /// Pictures on a native pack: the plan's sentence, and the `--vision <absolute path>` line the engine reads. No GPU, no real
    /// pack, and the picture file itself is a few bytes here: what is under test is who writes what, not the shard.
    #[test]
    fn the_native_picture_file_is_requested_unless_the_engine_or_control_rules_it_out() {
        let args_of = |cfg: &serde_json::Value| -> Vec<String> { cfg["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect() };

        // a build nobody can ask (its exe here is a stub that does not run) and that is not in Plinth's table of measured builds:
        // Ask for pictures when the companion exists, without promising support.
        let old = fixture_with("0.1.74");
        let build = crate::engine_build::installed_builds(&old.lib, EngineId::Strata).into_iter().next().unwrap();
        std::fs::write(build.root.join("engine-component.json"), r#"{"version":"0.1.74","files":[]}"#).unwrap();
        let companion = old.model.first().parent().unwrap().join(crate::qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"a picture shard").unwrap();
        let plan = old.strata.plan(&old.model, &LaunchOptions::default()).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images requested:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(sentence.contains("Plinth cannot tell whether this engine reads pictures"), "{sentence}");
        let (cfg, _) = run_config_of(&old);
        assert!(args_of(&cfg).windows(2).any(|a| a[0] == "--vision" && a[1] == companion.to_string_lossy()), "{:?}", args_of(&cfg));
        // unknown never refuses the start: the prepare above went through
        // a build of ANY name whose engine said vision=1 reads pictures: here a build named 0.1.74 with a record that says so
        let named_old = fixture_with("0.1.74");
        engine_says_vision(&named_old, "0.1.74");
        let companion = named_old.model.first().parent().unwrap().join(crate::qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"a picture shard").unwrap();
        let plan = named_old.strata.plan(&named_old.model, &LaunchOptions::default()).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images requested:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(sentence.contains("the engine said it") && sentence.contains("--features: features vision=1"), "{sentence}");
        let (cfg, _) = run_config_of(&named_old);
        assert!(args_of(&cfg).iter().any(|a| a == "--vision"), "the version does not matter, the engine's word does: {:?}", args_of(&cfg));

        // an engine that said vision=1 on a CUDA build: the plan says the engine reads it itself, and the run config names the absolute path
        let new = fixture_with("0.1.77");
        engine_says_vision(&new, "0.1.77");
        let companion = new.model.first().parent().unwrap().join(crate::qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion, b"a picture shard").unwrap();
        let plan = new.strata.plan(&new.model, &LaunchOptions::default()).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images requested:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(
            sentence.contains("engine 0.1.77") && sentence.contains("to read the pack's picture file") && sentence.contains("the engine said it") && sentence.contains(crate::qwen4::NATIVE_VISION.file_name()),
            "{sentence}"
        );
        let (cfg, prepared) = run_config_of(&new);
        let args = args_of(&cfg);
        let at = args.iter().position(|a| a == "--vision").unwrap_or_else(|| panic!("no --vision in {args:?}"));
        assert_eq!(args[at + 1], companion.to_string_lossy(), "the engine is given the file itself, not a bare switch: {args:?}");
        assert!(std::path::Path::new(&args[at + 1]).is_absolute(), "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--vision").count(), 1, "{args:?}");
        // the native route has no reader program and no "vision" section: the engine reads the shard
        assert!(cfg.get("vision").is_none(), "{cfg}");
        assert_eq!(cfg["model_name"], "qwen4-35b-a3b-compact", "the control reads the pack by its own build name when pictures are on: {cfg}");
        assert_eq!(cfg["aliases"], serde_json::json!(["m"]), "{cfg}");
        assert!(
            new.strata
                .launch_notes(&prepared, &crate::hardware::HardwareFacts::default())
                .iter()
                .any(|n| n.contains("Images requested") && n.contains(crate::qwen4::NATIVE_VISION.file_name())),
            "the report says the engine reads it"
        );

        // the control server is shown the engine: its own component folder is a folder of Plinth's, with the build's manifest in the layout
        // it scans, and nothing else (the exe stays the one in the run config)
        let spec = new.strata.launch_spec(&prepared, &new.strata.presets().remove(0), &crate::hardware::HardwareFacts::default());
        let view = std::path::PathBuf::from(&spec.env["STRATA_COMPONENTS_DIR"]);
        assert!(view.starts_with(new.lib.root().join("derived").join("strata-components")), "{view:?}");
        let manifest = view.join("shapes").join("q4_lite").join("engine").join("0.1.77").join("engine-component.json");
        assert!(manifest.is_file(), "{manifest:?}");
        assert!(!std::fs::read_dir(manifest.parent().unwrap()).unwrap().any(|e| e.unwrap().file_name() != "engine-component.json"), "nothing but the manifest");
        assert_eq!(cfg["exe"], prepared.build.server_exe.to_string_lossy().as_ref(), "the run config's exe is still the build's own");

        // the engine says yes and the control says no: off, with the control named, no flag, no folder, no family name
        let dropped = fixture_with("0.1.77");
        engine_and_control_say(&dropped, "0.1.77", crate::caps::Tri::No);
        let companion_d = dropped.model.first().parent().unwrap().join(crate::qwen4::NATIVE_VISION.file_name());
        std::fs::write(&companion_d, b"a picture shard").unwrap();
        let plan = dropped.strata.plan(&dropped.model, &LaunchOptions::default()).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images are off:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(sentence.contains("the engine reads pictures, but this build's control server drops --vision for this pack"), "{sentence}");
        let (cfg_d, prepared_d) = run_config_of(&dropped);
        assert!(!args_of(&cfg_d).iter().any(|a| a == "--vision") && cfg_d["model_name"] == "m" && cfg_d.get("aliases").is_none(), "{cfg_d}");
        let spec_d = dropped.strata.launch_spec(&prepared_d, &dropped.strata.presets().remove(0), &crate::hardware::HardwareFacts::default());
        assert!(!spec_d.env.contains_key("STRATA_COMPONENTS_DIR"), "text only: the control keeps its defaults");
        assert!(!dropped.lib.root().join("derived").join("strata-components").exists());

        // the file removed between the plan and the prepare: the start still prepares, and it is text-only (the picture file is a
        // companion, not part of the pack's approved identity, so losing it never refuses a start - the pack is complete without it)
        std::fs::remove_file(&companion).unwrap();
        let prepared = new.strata.prepare(&approve(&new), &NoProgress).unwrap();
        assert!(!prepared.artifacts.contains_key(crate::control::VISION_PACK), "nothing to pin, so no picture file is named");
        let spec = new.strata.launch_spec(&prepared, &new.strata.presets().remove(0), &crate::hardware::HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        assert!(!args_of(&cfg).iter().any(|a| a == "--vision"), "{:?}", args_of(&cfg));
    }

    /// Issue #386: a renamed Balanced-v3 pack gets the control's Balanced family name while the person's alias stays the model's name
    /// for clients (`aliases`), the pack's own picture companion is handed to the engine, and Off or a missing companion stays text only.
    #[test]
    fn a_renamed_balanced_pack_plans_vision_and_keeps_the_alias_while_off_and_missing_file_stay_off() {
        let args_of = |cfg: &serde_json::Value| -> Vec<String> { cfg["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect() };
        let fx = fixture_with_pack("0.1.77", "Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
        engine_and_control_say_family(&fx, "0.1.77", crate::caps::Tri::Yes, Some("qwen4-35b-a3b-balanced"));
        let companion = fx.model.first().parent().unwrap().join(crate::qwen4::NATIVE_VISION.file_name());
        let alias = "我的 Balanced 别名 / api-name";
        std::fs::write(&companion, b"a picture shard").unwrap();

        // Auto with the picture companion: pictures requested, Balanced family name in the run config, alias preserved.
        let opts = LaunchOptions { alias: Some(alias.into()), ..Default::default() };
        let plan = fx.strata.plan(&fx.model, &opts).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images requested:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(sentence.contains("engine 0.1.77") && sentence.contains(crate::qwen4::NATIVE_VISION.file_name()), "{sentence}");
        let mut resolved = fx.strata.resolve_inputs(plan, &NoProgress).unwrap();
        resolved.write_cap = Some(1 << 30);
        let prepared = fx.strata.prepare(&resolved, &NoProgress).unwrap();
        let spec = fx.strata.launch_spec(&prepared, &fx.strata.presets().remove(0), &HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        let args = args_of(&cfg);
        let at = args.iter().position(|a| a == "--vision").unwrap_or_else(|| panic!("no --vision: {args:?}"));
        assert_eq!(args[at + 1], companion.to_string_lossy(), "{args:?}");
        assert_eq!(args.iter().filter(|a| *a == "--vision").count(), 1, "{args:?}");
        assert_eq!(cfg["model_name"], "qwen4-35b-a3b-balanced", "{cfg}");
        assert_eq!(cfg["aliases"], serde_json::json!([alias]), "the API alias stays the person's name: {cfg}");
        assert!(cfg.get("vision").is_none(), "a native pack has no vision section: {cfg}");
        let view = std::path::PathBuf::from(&spec.env["STRATA_COMPONENTS_DIR"]);
        assert!(view.join("shapes").join("q4_lite").join("engine").join("0.1.77").join("engine-component.json").is_file(), "{view:?}");

        // A projector chosen by hand on the native route is still the pack's own picture companion, never the foreign file.
        let chosen = fx.model.first().parent().unwrap().join("some-mmproj.gguf");
        std::fs::write(&chosen, b"not a gguf").unwrap();
        let manual = LaunchOptions { alias: Some(alias.into()), mmproj: Some(MmprojChoice::File(chosen)), ..Default::default() };
        let plan = fx.strata.plan(&fx.model, &manual).unwrap();
        assert!(
            plan.steps.iter().any(|s| s.starts_with("Images requested:") && s.contains(crate::qwen4::NATIVE_VISION.file_name())),
            "{:?}",
            plan.steps
        );
        let mut resolved = fx.strata.resolve_inputs(plan, &NoProgress).unwrap();
        resolved.write_cap = Some(1 << 30);
        let prepared = fx.strata.prepare(&resolved, &NoProgress).unwrap();
        let spec = fx.strata.launch_spec(&prepared, &fx.strata.presets().remove(0), &HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        let args = args_of(&cfg);
        assert!(args.windows(2).any(|a| a[0] == "--vision" && a[1] == companion.to_string_lossy()), "{args:?}");
        assert!(!args.iter().any(|a| a.contains("some-mmproj")), "the hand-picked foreign projector is not passed: {args:?}");

        // Off wins even with the companion present: no --vision, the alias stays model_name, no family alias, no components folder.
        let off = LaunchOptions { alias: Some(alias.into()), mmproj: Some(MmprojChoice::Off), ..Default::default() };
        let plan = fx.strata.plan(&fx.model, &off).unwrap();
        assert!(plan.steps.iter().any(|s| s.starts_with("Images are off: you turned pictures off")), "{:?}", plan.steps);
        let mut resolved = fx.strata.resolve_inputs(plan, &NoProgress).unwrap();
        resolved.write_cap = Some(1 << 30);
        let prepared = fx.strata.prepare(&resolved, &NoProgress).unwrap();
        let spec = fx.strata.launch_spec(&prepared, &fx.strata.presets().remove(0), &HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        assert!(!args_of(&cfg).iter().any(|a| a == "--vision"), "{:?}", args_of(&cfg));
        assert_eq!(cfg["model_name"], alias, "off keeps the person's name and invents no family name: {cfg}");
        assert!(cfg.get("aliases").is_none() && !spec.env.contains_key("STRATA_COMPONENTS_DIR"), "{cfg}");

        // Auto without the companion: pictures off with the companion named, and the start asks for nothing.
        std::fs::remove_file(&companion).unwrap();
        let plan = fx.strata.plan(&fx.model, &LaunchOptions { alias: Some(alias.into()), ..Default::default() }).unwrap();
        let sentence = plan.steps.iter().find(|s| s.starts_with("Images are off:")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(sentence.contains(crate::qwen4::NATIVE_VISION.file_name()) && sentence.contains("is needed for pictures"), "{sentence}");
        let mut resolved = fx.strata.resolve_inputs(plan, &NoProgress).unwrap();
        resolved.write_cap = Some(1 << 30);
        let prepared = fx.strata.prepare(&resolved, &NoProgress).unwrap();
        let spec = fx.strata.launch_spec(&prepared, &fx.strata.presets().remove(0), &HardwareFacts::default());
        let file = spec.files.iter().find(|f| f.name == "strata-run.json").unwrap();
        let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
        assert!(!args_of(&cfg).iter().any(|a| a == "--vision") && cfg["model_name"] == alias && cfg.get("aliases").is_none(), "{cfg}");
    }

    /// Replaces the pack or the PLE table, leaving the four tokenizer files as they were.
    fn replace(fx: &Fx, which: &str) {
        let f = match which {
            "pack" => &fx.model.shards[0],
            _ => &fx.model.shards[1],
        };
        std::fs::write(f, format!("another {which}, another content")).unwrap();
    }

    #[test]
    fn a_pack_or_a_ple_replaced_after_the_approval_is_refused_at_prepare_and_an_unchanged_pack_prepares() {
        for which in ["pack", "ple"] {
            let fx = fixture();
            let approved = approve(&fx);
            // the same files still prepare: the approval is not over-strict
            let prepared = fx.strata.prepare(&approved, &NoProgress).unwrap();
            assert!(prepared.artifacts["tokenizer"].join("tokenizer.json").is_file(), "{which}");
            // only that file replaced, the tokenizer untouched: refused, and nothing is converted or reused
            replace(&fx, which);
            let e = fx.strata.prepare(&approved, &NoProgress).unwrap_err();
            assert_eq!(e.coded().code, Code::PlanInputChanged, "{which}: {e}");
            assert_eq!(e.coded().params["model"], "m", "{which}");
            assert!(matches!(e, Error::Refused { .. }), "{which}");
            // read again (a replan does that), it is content, and still not the approved content
            qwen4::resolve_content(&fx.lib, &fx.model, &NoProgress).unwrap();
            assert!(qwen4::identity_now(&fx.lib, &fx.model).unwrap().hashed, "{which}: the new file has a digest now");
            let e = fx.strata.prepare(&approved, &NoProgress).unwrap_err();
            assert_eq!(e.coded().code, Code::PlanInputChanged, "{which}: {e}");
            // planning again shows the files as they are now, and that plan is a new approval
            let fresh = approve(&fx);
            assert_ne!(fresh.input_identity, approved.input_identity, "{which}");
            assert!(fx.strata.prepare(&fresh, &NoProgress).is_ok(), "{which}: the new files prepare");
        }
    }

    #[test]
    fn the_identity_of_a_native_pack_names_every_large_file_by_content_and_is_a_preview_until_they_are_read() {
        let fx = fixture();
        // the plan alone: only the tokenizer files have been read
        let preview = fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap().input_identity.unwrap();
        assert!(!preview.hashed && !preview.approvable());
        // the read reports each large file by name and size (part 1 and part 2 of the set)
        let events = Events(Default::default());
        let approved = fx.strata.resolve_inputs(fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap(), &events).unwrap();
        let id = approved.input_identity.unwrap();
        assert!(id.hashed && id.approvable());
        let got: Vec<(String, Option<u64>)> = events.0.lock().unwrap().iter().map(|e: &ProgressEvent| (e.task.clone(), e.total_bytes)).collect();
        for part in [1, 2] {
            let (task, total) = got.iter().find(|(t, _)| t == &format!("hash weights:shard-{part}")).unwrap_or_else(|| panic!("no event for part {part}: {got:?}"));
            assert_eq!(*total, Some(std::fs::metadata(&fx.model.shards[part - 1]).unwrap().len()), "part {part} says how many bytes it has");
            assert!(task.ends_with(&format!("shard-{part}")));
        }
        // reading again changes nothing: the records answer while size and time stay the same
        let again = fx.strata.resolve_inputs(fx.strata.plan(&fx.model, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
        assert_eq!(again.input_identity, Some(id.clone()));
    }

    /// The host's own start path: it plans again under its operation lock and holds that plan to the approval. A pack or a PLE
    /// that is not the approved one is refused there (the desktop's earlier check is not the only one); an unchanged pack passes
    /// the check and goes on to prepare and launch.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_host_refuses_a_native_pack_or_ple_that_is_not_the_approved_one() {
        for which in ["pack", "ple"] {
            let fx = fixture();
            let approved = approve(&fx);
            replace(&fx, which);
            let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
            let host = EngineHost::new(fx.lib.clone(), gw);
            let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(fx.lib.clone()));
            let e = host
                .switch_to_approved(adapter, &fx.model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &StartOptions::default(), approved.input_identity.as_ref(), &NoProgress)
                .await
                .unwrap_err();
            assert_eq!(e.coded().code, Code::PlanInputChanged, "{which}: {e}");
            assert_eq!(e.coded().params["model"], "m", "{which}");
            assert!(host.running().is_none(), "{which}: nothing was started");
        }
        // unchanged: the approval is accepted, the files are prepared and the launch is tried (the fixture's engine is not a
        // program, so the launch itself fails; what matters is that the start got past the approval and the preparation)
        let fx = fixture();
        let approved = approve(&fx);
        let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
        let host = EngineHost::new(fx.lib.clone(), gw);
        let adapter: Arc<dyn EngineAdapter> = Arc::new(StrataAdapter::new(fx.lib.clone()));
        let e = host
            .switch_to_approved(adapter, &fx.model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &StartOptions::default(), approved.input_identity.as_ref(), &NoProgress)
            .await
            .unwrap_err();
        assert!(matches!(e, Error::StartFailed { .. }), "the unchanged pack is not refused by the approval: {e}");
        assert!(!matches!(e.coded().code, Code::PlanInputChanged | Code::PlanInputsUnresolved), "{e}");
    }
}

//! What a conversion is expected to write, for the model it is given.
//!
//! The verified file set (the two SC117 UD-Q4_K_XL parts) has exact sizes: they were measured on the real conversion. Any other
//! file has none, so its sizes are worked out from the file itself, from its own tensor directory and file sizes, as an upper
//! bound that errs high, and the plan says it is an estimate (`DerivedPlan::write_exact`, `Job::write_exact`). The user approves
//! a write cap on the estimate and the generic executor holds the run to it ([`crate::convert::WriteLimits`]), so an estimate
//! that is too low stops the run cleanly instead of filling the disk.
//!
//! The bounds, per route:
//!
//! * Strata trunk: the trunk is the GGUF without the per-layer token table (the PLE table, which the engine reads from its own
//!   file), so the file bytes minus the PLE bytes, plus room for the rewritten header.
//! * Strata pack: the dense weights are stored as BF16 or F32, so at most 2 bytes per element for every 16-bit or quantized
//!   tensor and 4 for F32, over the tensors that are not experts and not the PLE table; plus room for the tokenizer files.
//! * Basalt pack: the whole file again (experts, dense weights and the PLE table are kept as they are) plus the dense pool bound
//!   above (float tensors are kept in the dense pool and in the file section), plus room for the sections' alignment, the
//!   tokenizer and the metadata. The requantize and drafter steps add their own sizes on top, see `basalt::pack_job`.
//!
//! When the tensor directory of a file cannot be read, the estimate falls back to twice the file's size.

use crate::gguf;
use crate::library::Library;
use crate::qwen4;
use crate::types::{EngineId, ModelFiles};

/// Room for a rewritten GGUF header (the trunk copies the metadata, the vocabulary included).
pub const HEADER_SLACK: u64 = 64 << 20;
/// Room for the tokenizer files, the indexes and the small files next to a Strata pack.
pub const PACK_SLACK: u64 = 256 << 20;
/// Room for a Basalt pack's section alignment (2 MiB per section), tokenizer, metadata and licence text.
pub const BASALT_SLACK: u64 = 1 << 30;
/// Room for a converted tokenizer of any model.
pub const TOKENIZER_BYTES: u64 = 128 << 20;
/// The verified Strata outputs: trunk, pack, expert profile (measured on the real conversion).
pub const STRATA_VERIFIED: [u64; 3] = [24_125_226_112, 809_652_736, 81_944];
/// Room for the files a tokenizer conversion writes besides the converted tokenizer (a few small ones).
const NATIVE_TOKENIZER_SLACK: u64 = 16 << 20;
/// The verified PolyStrata tokenizer output.
pub const POLYSTRATA_VERIFIED: u64 = 14_000_000;
/// The expert profile has a fixed shape (`--n-layer 40 --n-expert 256`), whatever the model.
const PROFILE_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    pub bytes: u64,
    /// Exact only for the verified file set; every other size is an upper bound.
    pub exact: bool,
}

/// Is this the verified file set the exact sizes were measured on? Only when its content is proven: the SHA-256 of every part
/// is the published one ([`qwen4::SetState::Verified`]). Files that merely have the verified sizes, or whose digest Plinth has
/// not computed yet, get the estimate and no exact figure. Reads no file contents.
pub fn is_verified(lib: &Library, model: &ModelFiles) -> bool {
    qwen4::set_state(lib, model) == qwen4::SetState::Verified && model.facts.architecture.as_deref() == Some("qwen4exp")
}

/// What the tensor directories of the model's files say.
struct Shape {
    total: u64,
    ple: u64,
    /// Upper bound of what the dense weights take stored as BF16 / F32.
    dense: u64,
    /// False when a directory could not be read and the numbers are a fallback.
    read: bool,
}

/// Bytes one element takes stored in the dense pool: 4 for F32 and I32, 8 for the 64-bit types, 1 for I8, 2 for everything else
/// (F16, BF16 and every quantized type are stored as BF16).
fn stored_width(ggml_type: u32) -> u64 {
    match ggml_type {
        0 | 26 => 4,
        27 | 28 => 8,
        24 => 1,
        _ => 2,
    }
}

fn shape(model: &ModelFiles) -> Shape {
    let total = model.total_bytes;
    let mut s = Shape { total, ple: model.facts.ple_bytes.min(total), dense: 0, read: true };
    for shard in &model.shards {
        match gguf::read_tensor_table(shard) {
            Ok(t) => {
                for e in &t.tensors {
                    if e.name == qwen4::PLE_TENSOR || e.name.contains("_exps") {
                        continue;
                    }
                    s.dense = s.dense.saturating_add(e.elements().saturating_mul(stored_width(e.ggml_type)));
                }
            }
            Err(_) => s.read = false,
        }
    }
    if !s.read {
        s.dense = total;
        s.ple = 0;
    }
    s
}

/// The Strata GGUF route's three steps: trunk, pack, expert profile. The verified file set gets its measured sizes.
pub fn strata_gguf_steps(lib: &Library, model: &ModelFiles) -> ([u64; 3], bool) {
    if is_verified(lib, model) {
        return (STRATA_VERIFIED, true);
    }
    let s = shape(model);
    ([s.total.saturating_sub(s.ple).saturating_add(HEADER_SLACK), s.dense.saturating_add(PACK_SLACK), PROFILE_BYTES], false)
}

/// The Basalt pack, before the requantize and drafter steps' own sizes are added.
pub fn basalt_pack_bytes(lib: &Library, model: &ModelFiles) -> Estimate {
    if is_verified(lib, model) {
        return Estimate { bytes: crate::basalt::PACK_BYTES, exact: true };
    }
    let s = shape(model);
    Estimate { bytes: s.total.saturating_add(s.dense).saturating_add(BASALT_SLACK), exact: false }
}

/// The PolyStrata tokenizer conversion.
pub fn polystrata_tokenizer_bytes(lib: &Library, model: &ModelFiles) -> Estimate {
    if is_verified(lib, model) {
        Estimate { bytes: POLYSTRATA_VERIFIED, exact: true }
    } else {
        Estimate { bytes: TOKENIZER_BYTES, exact: false }
    }
}

/// The native Strata pack's tokenizer conversion: Strata's own converter turns the four tokenizer files next to the pack into a
/// folder of the same kind (about 13 MB for the verified pack). No size was measured exactly, so this is always an upper bound
/// from the sizes of the files it reads (three times their size, and a margin), never marked exact.
pub fn native_tokenizer_bytes(model: &ModelFiles) -> Estimate {
    let read: u64 = model.companions.iter().map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum();
    Estimate { bytes: native_tokenizer_upper_bound(read), exact: false }
}

pub fn native_tokenizer_upper_bound(input_bytes: u64) -> u64 {
    input_bytes.saturating_mul(3).saturating_add(NATIVE_TOKENIZER_SLACK)
}

/// What converting `model` for `engine` is expected to write when no build is installed yet and no job can be planned: the
/// route's estimate without the steps that depend on the build (the requantize and drafter steps of Basalt). The plan made
/// once the build is there is the one the user's approval is held to; if it is larger the run asks again.
pub fn preview(lib: &Library, engine: EngineId, model: &ModelFiles) -> Option<Estimate> {
    match engine {
        EngineId::Strata if qwen4::is_strata_native(model.first()) => Some(native_tokenizer_bytes(model)),
        EngineId::Strata => {
            let (steps, exact) = strata_gguf_steps(lib, model);
            Some(Estimate { bytes: steps.iter().sum(), exact })
        }
        EngineId::Basalt => Some(basalt_pack_bytes(lib, model)),
        EngineId::Polystrata => Some(polystrata_tokenizer_bytes(lib, model)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;

    /// A GGUF file of `tensors` (name, dims, ggml type) that is `data` bytes long after its header.
    fn file(dir: &std::path::Path, name: &str, tensors: &[(&str, &[u64], u32)], data: usize) -> std::path::PathBuf {
        let mut b = Builder::new().str("general.architecture", "qwen4exp").data(data);
        for (i, (n, dims, ty)) in tensors.iter().enumerate() {
            b = b.tensor_typed(n, dims, *ty, (i * 32) as u64);
        }
        let p = dir.join(name);
        std::fs::write(&p, b.build()).unwrap();
        p
    }

    fn model_of(path: &std::path::Path) -> ModelFiles {
        ModelFiles::from_gguf(path).unwrap()
    }

    #[test]
    fn a_file_outside_the_verified_set_gets_a_size_from_its_own_tensors_and_is_marked_as_an_estimate() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        // 1000 x 1000 F32 (dense), 1000 x 1000 Q8_0 (dense, stored as BF16), an expert tensor, and the PLE table
        let p = file(
            t.path(),
            "m.gguf",
            &[
                ("blk.0.attn_norm.weight", &[1000, 1000], 0),
                ("blk.0.attn_q.weight", &[1000, 1000], 8),
                ("blk.0.ffn_down_exps.weight", &[1000, 1000], 14),
                ("per_layer_token_embd.weight", &[1000, 1000], 12),
            ],
            4096,
        );
        let m = model_of(&p);
        assert!(!is_verified(&lib, &m));
        let (steps, exact) = strata_gguf_steps(&lib, &m);
        assert!(!exact);
        // the dense bound counts the F32 at 4 bytes and the Q8_0 at 2, and leaves out the experts and the PLE table
        assert_eq!(steps[1], 4_000_000 + 2_000_000 + PACK_SLACK);
        assert_eq!(steps[2], PROFILE_BYTES);
        assert!(steps[0] >= m.total_bytes.saturating_sub(m.facts.ple_bytes) && steps[0] <= m.total_bytes + HEADER_SLACK);
        let b = basalt_pack_bytes(&lib, &m);
        assert!(!b.exact);
        assert_eq!(b.bytes, m.total_bytes + 6_000_000 + BASALT_SLACK);
        assert_eq!(polystrata_tokenizer_bytes(&lib, &m), Estimate { bytes: TOKENIZER_BYTES, exact: false });
        // the preview adds the three Strata steps
        assert_eq!(preview(&lib, EngineId::Strata, &m), Some(Estimate { bytes: steps.iter().sum(), exact: false }));
        assert_eq!(preview(&lib, EngineId::LlamaCpp, &m), None);
    }

    #[test]
    fn the_estimate_of_a_bigger_model_is_bigger_so_the_reference_size_is_never_reused() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let small = file(t.path(), "s.gguf", &[("blk.0.attn_q.weight", &[100, 100], 8)], 1 << 10);
        let big = file(t.path(), "b.gguf", &[("blk.0.attn_q.weight", &[100, 100], 8)], 8 << 20);
        let (ms, mb) = (model_of(&small), model_of(&big));
        assert!(mb.total_bytes > ms.total_bytes);
        assert!(basalt_pack_bytes(&lib, &mb).bytes > basalt_pack_bytes(&lib, &ms).bytes);
        assert!(strata_gguf_steps(&lib, &mb).0[0] > strata_gguf_steps(&lib, &ms).0[0]);
        // and neither is the reference model's measured size
        assert_ne!(basalt_pack_bytes(&lib, &ms).bytes, crate::basalt::PACK_BYTES);
        assert_ne!(strata_gguf_steps(&lib, &ms).0, STRATA_VERIFIED);
    }

    #[test]
    fn a_file_whose_tensor_directory_cannot_be_read_falls_back_to_twice_its_size() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let p = file(t.path(), "m.gguf", &[("blk.0.attn_q.weight", &[100, 100], 8)], 1 << 12);
        let mut m = model_of(&p);
        std::fs::write(&p, b"not a gguf file at all").unwrap();
        m.total_bytes = 1_000_000;
        let (steps, exact) = strata_gguf_steps(&lib, &m);
        assert!(!exact);
        assert_eq!(steps[0], 1_000_000 + HEADER_SLACK);
        assert_eq!(steps[1], 1_000_000 + PACK_SLACK);
        assert_eq!(basalt_pack_bytes(&lib, &m).bytes, 2_000_000 + BASALT_SLACK);
    }
}

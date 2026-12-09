//! The file name of a vision projector, read the same way by every crate.
//!
//! A multimodal GGUF model comes in two files: the weights and a projector that turns pictures into
//! tokens. Hugging Face GGUF repositories publish the projector under names taken from llama.cpp's
//! own convention, and the spellings differ from repository to repository:
//!
//! * `mmproj-F16.gguf`, `mmproj-model-bf16.gguf` — the plain convention (Qwen, gemma, gpt-oss and
//!   most community conversions).
//! * `Model-mmproj-f16.gguf`, `MMPROJ-model.gguf` — the same word as a suffix, or in capitals.
//! * `mm_proj-F16.gguf`, `mm-proj-F16.gguf` — the word split in two.
//! * `Qwen2.5-VL-7B-vision-projector.gguf`, `*-projector.gguf` — spelt out.
//! * `Qwen3.8-27B-Uncensored-vision-f16.gguf` — named after the vision tower instead, with no `mmproj`
//!   at all (`qaqab/Qwen3.8-27B-Uncensored-Q4_K_M-Vision-GGUF`).
//!
//! What is deliberately *not* a rule is the bare word "vision": the weights of a vision model carry
//! it too (`Granite-Vision-3.3-2B-BE-Q4_K_M.gguf`, `qwen4-35b-a3b-Vision-Q4_K_XL.gguf`), and calling
//! those a projector would take the model itself off the list. Only the `<name>-vision-<precision>`
//! tail counts, because a weights file puts its quantisation there (`-Q4_K_M`, `-Q8_0`) and the
//! floating-point precisions are what a projector is published in.

/// A file name that is a vision projector: a `.gguf` named after one, in any of the spellings above.
///
/// The comparison is on the last path segment (folders are not part of a file's name) and ignores case.
pub fn is_projector(name: &str) -> bool {
    let n = last_segment(name).to_ascii_lowercase();
    let Some(stem) = n.strip_suffix(".gguf") else {
        return false;
    };
    if is_named_mmproj(&n) {
        return true;
    }
    // `...-vision-f16.gguf`: the projector named after the tower. Only a floating-point precision
    // may follow the word, so a weights file (`...-vision-Q4_K_M.gguf`) never matches.
    ["f16", "f32", "bf16", "fp16", "fp32"].iter().any(|f| ["-", "_", "."].iter().any(|sep| {
        stem.strip_suffix(&format!("{sep}{f}")).is_some_and(|head| head.ends_with("vision"))
    }))
}

/// A name that says `mmproj` in one of its spellings: the strong form, which needs no check of the
/// file itself. `...-vision-f16.gguf` is a projector name too ([`is_projector`]), but a weaker one.
pub fn is_named_mmproj(name: &str) -> bool {
    let n = last_segment(name).to_ascii_lowercase();
    if !n.ends_with(".gguf") {
        return false;
    }
    ["mmproj", "mm-proj", "mm_proj", "projector"].iter().any(|word| n.contains(word))
}

fn last_segment(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every spelling the ecosystem publishes a projector under, and a path to it.
    #[test]
    fn the_spellings_a_projector_is_published_under_are_projectors() {
        for n in [
            "mmproj-F16.gguf",
            "mmproj-model-bf16.gguf",
            "mmproj-F32.gguf",
            "mmproj-BF16.gguf",
            "mmproj-VisionPsy2-850M-q8.gguf",
            "Model-mmproj-f16.gguf",
            "MODEL-MMPROJ-F16.GGUF",
            "mm_proj-F16.gguf",
            "mm-proj-f16.gguf",
            "Qwen2.5-VL-7B-vision-projector.gguf",
            "some-model-Projector.gguf",
            // the vision tower's own name, with no mmproj in it
            "Qwen3.8-27B-Uncensored-vision-f16.gguf",
            "Model-vision-bf16.gguf",
            // a folder in front of the name does not hide it
            "quant A/mmproj-F16.gguf",
            "sub\\dir\\mmproj-Q8_0.gguf",
        ] {
            assert!(is_projector(n), "{n}");
            if !n.contains("vision-") {
                assert!(is_named_mmproj(n), "{n}");
            }
        }
    }

    /// The weights of a vision model are not its projector, however often they say "vision".
    #[test]
    fn the_weights_of_a_vision_model_are_not_a_projector() {
        for n in [
            "model-Q4_K_M.gguf",
            "Granite-Vision-3.3-2B-BE-Q4_K_M.gguf",
            "Granite-Vision-3.3-2B-BE-F16.gguf",
            "qwen4-35b-a3b-Vision-Q4_K_XL.gguf",
            "Qwen3.8-27B-Uncensored-Q4_K_M.gguf",
            "VisionPsy2-850M-bf16.gguf",
            "DeepSeek-V4-Flash-Vision-Exp-UD-Q4_K_XL-00002-of-00005.gguf",
            // not a GGUF file at all, or not a projector name
            "mmproj.txt",
            "mmproj-F16.gguf.part",
            "imatrix_unsloth.gguf",
            "SHA256SUMS.txt",
            "vision-f16.safetensors",
        ] {
            assert!(!is_projector(n), "{n}");
        }
        assert!(!is_named_mmproj("Qwen3.8-27B-Uncensored-vision-f16.gguf"), "a weaker name than mmproj");
        assert!(!is_named_mmproj("Granite-Vision-3.3-2B-BE-F16.gguf"));
    }
}

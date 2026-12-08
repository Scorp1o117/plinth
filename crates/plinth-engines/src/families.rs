//! Which model families each engine reads, as data.
//!
//! The recommendation order only offers an engine for a model the engine's own documentation lists. That is a table,
//! not a set of `if`s in the order: [`FAMILIES`] is the whole answer, one row per `general.architecture` the four
//! projects document, and [`reads`] is the only reader of it.
//!
//! **Windows only.** PolyStrata runs GLM 5.3 Flash and DeepSeek V4 Flash on Linux alone (`docs/INSTALL.md`,
//! "What you need"), so those rows list the engines whose *Windows* package covers the family. Plinth is a Windows
//! application and says so rather than offering a package that does not exist for this system.
//!
//! The `arch` strings are the values `general.architecture` carries in a GGUF of that family, as llama.cpp's
//! `llama-arch.cpp` (b12971) names them — the same names Plinth already reads to warn about unverified files
//! (`crate::qwen4`). Where several families share an architecture (Ornith 1.5, Tiel Coder and MiniCPM-V are
//! `qwen35moe`; Qwen3.8-Flash-Next and Qwen4-35B-A3B are `qwen4exp`) one row covers all of them, because the engine
//! cannot tell them apart either.
//!
//! Sources, per row:
//!
//! * Strata — `README.md` "Models" and `docs/MODELS.md`, `docs/QWEN4_35B.md`, plus the per-shape engine packages in the
//!   signed feed (`q4_lite`, `hy4`, `inkling2`, `ling32`, `dsv41`).
//! * PolyStrata — `README.md` "It runs fourteen models" and each family's page under `docs/models/`.
//! * Basalt — `README.md` "Models" table and `docs/building.md#building-only-some-models` (`-DBASALT_MODELS` ids).
//! * llama.cpp — `crates/plinth-hub/data/llama-archs.json`, generated from `llama-arch.cpp` at the pinned release.
//!
//! An architecture no row names is [`llama.cpp`](EngineId::LlamaCpp) only, which is what the table has always meant:
//! the general GGUF engine reads anything it knows, and the specialists are named for what they were built for.

use crate::types::EngineId;

/// One model family and the engines whose Windows package reads it.
#[derive(Debug, Clone, Copy)]
pub struct Family {
    /// The value of `general.architecture` in a GGUF of this family.
    pub arch: &'static str,
    /// The models a person would recognise, for the engine card and the CLI.
    pub label: &'static str,
    /// Engines that read this family on Windows, best first, llama.cpp always last. Empty of a specialist means that
    /// engine does not read this family at all.
    pub engines: &'static [EngineId],
}

/// Every family at least one of Strata, PolyStrata or Basalt documents. `llama.cpp` reads all of them too, and every
/// architecture not listed here.
pub const FAMILIES: &[Family] = &[
    Family {
        arch: "qwen4exp",
        label: "Qwen4-35B-A3B, Qwen3.8-Flash-Next",
        engines: &[EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "qwen35moe",
        label: "Qwen3.6-35B-A3B, Ornith 1.5, Tiel Coder, MiniCPM-V 4.7",
        engines: &[EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "hy_v4_flash",
        label: "Hy4-Flash",
        engines: &[EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "inkling2",
        label: "Inkling 2 Mini",
        engines: &[EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "gemma4",
        label: "Gemma 4",
        engines: &[EngineId::Polystrata, EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "glm5-next",
        label: "GLM-5.3-Flash",
        engines: &[EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "deepseek41",
        label: "DeepSeek-V4.1-Flash",
        engines: &[EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "lfm2moe",
        label: "LFM2.5-24B-A2B",
        engines: &[EngineId::Polystrata, EngineId::LlamaCpp],
    },
    Family {
        arch: "flint",
        label: "Flint 40B-A2.5B",
        engines: &[EngineId::Polystrata, EngineId::LlamaCpp],
    },
    Family {
        arch: "clover_moe",
        label: "Clover-35B-A3B-Preview",
        engines: &[EngineId::Polystrata, EngineId::LlamaCpp],
    },
    Family {
        arch: "kolibri1",
        label: "Kolibri 1",
        engines: &[EngineId::Polystrata, EngineId::LlamaCpp],
    },
    Family {
        arch: "qwen35",
        label: "Qwen3.8-27B",
        engines: &[EngineId::Basalt, EngineId::LlamaCpp],
    },
    Family {
        arch: "ernie4_5-moe",
        label: "ERNIE-5.5-Flash",
        engines: &[EngineId::Basalt, EngineId::LlamaCpp],
    },
];

/// The row for an architecture, when one of the specialists documents it.
pub fn family_of(arch: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.arch == arch)
}

/// Does `engine` read a GGUF of this architecture? `false` for an architecture no row names and for every specialist,
/// and `true` for llama.cpp (the general GGUF engine reads anything its own architecture list knows, and its own
/// probe is the one that answers for a file it does not).
pub fn reads(engine: EngineId, arch: &str) -> bool {
    if engine == EngineId::LlamaCpp {
        return true;
    }
    family_of(arch).is_some_and(|f| f.engines.contains(&engine))
}

/// The engines that read this architecture, in the order of the row (which the recommendation re-orders per card).
pub fn engines_for(arch: &str) -> &'static [EngineId] {
    family_of(arch).map_or(&[EngineId::LlamaCpp], |f| f.engines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_lists_llama_cpp_last_and_no_engine_twice() {
        for f in FAMILIES {
            assert_eq!(f.engines.last(), Some(&EngineId::LlamaCpp), "{} must end with llama.cpp", f.arch);
            let mut seen = std::collections::BTreeSet::new();
            for e in f.engines {
                assert!(seen.insert(e.as_str()), "{} lists {} twice", f.arch, e.as_str());
            }
            assert!(!f.label.is_empty(), "{} has no label", f.arch);
        }
    }

    #[test]
    fn an_architecture_no_row_names_is_llama_cpp_only() {
        assert_eq!(engines_for("llama"), &[EngineId::LlamaCpp]);
        assert_eq!(engines_for("mistral3"), &[EngineId::LlamaCpp]);
        assert_eq!(engines_for(""), &[EngineId::LlamaCpp]);
        for e in [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt] {
            assert!(!reads(e, "llama"), "{} must not claim a generic GGUF", e.as_str());
        }
    }

    #[test]
    fn the_families_the_report_checked_read_what_the_projects_document() {
        assert!(reads(EngineId::Strata, "qwen4exp"));
        assert!(reads(EngineId::Polystrata, "qwen4exp"));
        assert!(reads(EngineId::Basalt, "qwen4exp"));
        // Strata does not list Gemma 4, LFM2.5 or Flint; PolyStrata does.
        assert!(!reads(EngineId::Strata, "gemma4"));
        assert!(reads(EngineId::Polystrata, "gemma4"));
        // GLM 5.3 Flash and DeepSeek V4 Flash on Windows: Basalt only (PolyStrata's are Linux-only).
        assert!(reads(EngineId::Basalt, "glm5-next"));
        assert!(!reads(EngineId::Polystrata, "glm5-next"));
        assert!(reads(EngineId::Basalt, "deepseek41"));
        assert!(!reads(EngineId::Polystrata, "deepseek41"));
        // a Hy4-Flash pack is a Strata shape, and PolyStrata ships one too
        assert!(reads(EngineId::Strata, "hy_v4_flash") && reads(EngineId::Polystrata, "hy_v4_flash"));
    }

    #[test]
    fn llama_cpp_reads_every_architecture_it_is_asked_about() {
        for arch in ["qwen4exp", "gemma4", "llama", "mistral3", "phi3", "", "deepseek41"] {
            assert!(reads(EngineId::LlamaCpp, arch), "{arch}");
        }
    }

    #[test]
    fn the_rows_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for f in FAMILIES {
            assert!(seen.insert(f.arch), "{} has two rows", f.arch);
        }
    }
}

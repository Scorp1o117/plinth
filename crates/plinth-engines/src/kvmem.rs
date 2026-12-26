//! KVMem launcher token arguments. Keep legacy estimates separate from the
//! actual request. Neither the ordinary PolyStrata adapter nor its defaults
//! participate in this conversion.

/// Resolved token counts after the caller has applied user overrides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenRequest {
    pub block: u32,
    pub budget: u32,
    pub reserve: u32,
    pub prefill: u32,
}

/// Expected legacy launcher behavior, not an observed engine result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyEstimate {
    pub budget: u32,
    pub reserve: u32,
    pub prefill: u32,
}

impl TokenRequest {
    /// Only the original request can produce launcher arguments.
    pub fn args(&self) -> [String; 8] {
        [
            "--kvmem-block-tokens".into(),
            self.block.to_string(),
            "--budget".into(),
            self.budget.to_string(),
            "--reserve".into(),
            self.reserve.to_string(),
            "--prefill".into(),
            self.prefill.to_string(),
        ]
    }

    /// Legacy launchers align both pools down to whole blocks before
    /// limiting prefill to the aligned reserve. Unknown layouts have no
    /// estimate and still retain their exact arguments.
    pub fn legacy_estimate(&self) -> Option<LegacyEstimate> {
        if !matches!(self.block, 32 | 64) {
            return None;
        }
        let align = |tokens: u32| tokens - tokens % self.block;
        let reserve = align(self.reserve);
        Some(LegacyEstimate {
            budget: align(self.budget),
            reserve,
            prefill: self.prefill.min(reserve),
        })
    }
}

pub mod adapter;
pub mod identity;

pub use adapter::KvmemAdapter;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_rounding_never_rewrites_requested_arguments() {
        let request = TokenRequest {
            block: 64,
            budget: 32_799,
            reserve: 2_050,
            prefill: 2_400,
        };
        assert_eq!(
            request.legacy_estimate(),
            Some(LegacyEstimate {
                budget: 32_768,
                reserve: 2_048,
                prefill: 2_048,
            })
        );
        assert_eq!(
            request.args(),
            [
                "--kvmem-block-tokens",
                "64",
                "--budget",
                "32799",
                "--reserve",
                "2050",
                "--prefill",
                "2400",
            ]
        );
    }

    #[test]
    fn smaller_prefill_is_preserved_across_block_sizes() {
        for (block, aligned) in [(32, 96), (64, 64)] {
            let request = TokenRequest {
                block,
                budget: 225,
                reserve: 97,
                prefill: 63,
            };
            assert_eq!(
                request.legacy_estimate(),
                Some(LegacyEstimate {
                    budget: aligned + 128,
                    reserve: aligned,
                    prefill: 63,
                })
            );
        }
    }

    #[test]
    fn unknown_layout_skips_only_the_estimate() {
        for block in [0, 128] {
            let request = TokenRequest {
                block,
                budget: 512,
                reserve: 256,
                prefill: 384,
            };
            assert_eq!(request.legacy_estimate(), None);
            assert_eq!(request.args()[1], block.to_string());
        }
    }
}

#[cfg(test)]
mod adapter_tests;

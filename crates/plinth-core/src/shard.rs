//! One split-GGUF file name, read once and shared by every crate that pairs shards.
//!
//! A split model is `name-00001-of-00002.gguf`, `name-00002-of-00002.gguf`, ... — a five-digit
//! part number and a five-digit total. Download tools (IDM, browsers, `curl` resumes) often rename
//! the second copy they save to `...-00002-of-00002-2.gguf`, `... (1).gguf` or `... copy.gguf`.
//! Those names still say which part they are, but the plain pattern misses them, and the model then
//! looks like only its first shard exists (issue #81). [`parse_shard_name`] reads the core pattern
//! and tolerates exactly those downloader suffixes after it; a name that does not match even then
//! is not a shard of a split model at all.

/// One file name of a split GGUF: `name-00002-of-00005.gguf` (with an optional downloader suffix).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardName {
    /// The model name without the `-0000N-of-0000M` core and without the suffix.
    pub base: String,
    /// The part number, 1-based.
    pub index: u32,
    /// How many parts the split has.
    pub total: u32,
    /// The exact file name the parts are expected under (`name-00002-of-00005.gguf`): the name a
    /// renamed copy has to go back to.
    pub expected: String,
    /// True when a downloader suffix (`-2`, ` (1)`, ` copy`, a repeated shard number, ...) was
    /// stripped to read the core: the file is a renamed copy, not the file as published.
    pub renamed: bool,
}

fn expected_name(base: &str, index: u32, total: u32) -> String {
    format!("{base}-{index:05}-of-{total:05}.gguf")
}

/// Trims one downloader suffix off the end of a stem (the part before `.gguf`), repeatedly, so
/// `...-00002-of-00002-2 (1)` reads as the plain core. Only the shapes download tools add are
/// stripped: a trailing `-N` counter, a ` (N)` or `[N]` browser counter, the word `copy`, and a
/// repeated `-0000N-of-0000M` core token.
fn strip_downloader_suffixes(mut stem: &str) -> &str {
    'outer: loop {
        let s = stem.trim_end();
        // ` (1)`, ` [2]`: a counter in brackets, with or without a space before it.
        if let Some(open) = s.rfind(['(', '[']) {
            let close = match s.as_bytes()[open] {
                b'(' => s.rfind(')'),
                _ => s.rfind(']'),
            };
            // Unmatched or reversed delimiters are not a browser counter, only ordinary filename text.
            if let Some(close) = close.filter(|&close| close > open) {
                let inside = &s[open + 1..close];
                if !inside.is_empty() && inside.bytes().all(|b| b.is_ascii_digit()) && close == s.len() - 1 {
                    stem = &s[..open];
                    continue;
                }
            }
        }
        // ` copy`, `-copy`: the word a file manager adds, case-insensitive.
        let lower = s.to_ascii_lowercase();
        for word in [" copy", "-copy", "_copy"] {
            if lower.ends_with(word) {
                stem = &s[..s.len() - word.len()];
                continue 'outer;
            }
        }
        // `-2`, `-3`: IDM's counter. A single dash and digits, at most three of them (a longer run
        // of digits is part of a name, or a shard number).
        if let Some(dash) = s.rfind('-') {
            let tail = &s[dash + 1..];
            if !tail.is_empty() && tail.len() <= 3 && tail.bytes().all(|b| b.is_ascii_digit()) {
                stem = &s[..dash];
                continue;
            }
        }
        // `-00002-of-00002`: a repeated shard-number token (a copy saved under the full name again).
        // Only when a full core is left in front of it, so the core itself is never eaten.
        if let Some(pos) = s.rfind("-of-") {
            let tail = &s[pos + 4..];
            let digits = tail.split('-').next().unwrap_or("");
            if digits.len() == 5 && digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Some(dash) = s[..pos].rfind('-') {
                    let idx = &s[dash + 1..pos];
                    if idx.len() == 5 && idx.bytes().all(|b| b.is_ascii_digit()) && s[..dash].contains("-of-") {
                        stem = &s[..dash];
                        continue;
                    }
                }
            }
        }
        return s;
    }
}

/// `name-00002-of-00005.gguf` -> its parts term, tolerating a downloader suffix after the core.
///
/// The core must still have the exact shape: a five-digit part number and a five-digit total
/// (`-00002-of-00005`), a part number inside the total, and a `.gguf` extension. A name without
/// that core (`model.gguf`, `m-2-of-5.gguf`, `m-00006-of-00005.gguf`) is `None`: it is a single
/// file, or it is renamed in a way that hides which part it is.
pub fn parse_shard_name(file_name: &str) -> Option<ShardName> {
    let lower = file_name.to_ascii_lowercase();
    let stem_lower = lower.strip_suffix(".gguf")?;
    let stem = &file_name[..stem_lower.len()];
    let core = strip_downloader_suffixes(stem);
    let renamed = core.len() != stem.len();
    let (rest, total_s) = core.rsplit_once("-of-")?;
    let (base, index_s) = rest.rsplit_once('-')?;
    if index_s.len() != 5 || total_s.len() != 5 || base.is_empty() {
        return None;
    }
    let (index, total) = (index_s.parse::<u32>().ok()?, total_s.parse::<u32>().ok()?);
    if index == 0 || total == 0 || index > total {
        return None;
    }
    Some(ShardName {
        base: base.to_string(),
        index,
        total,
        expected: expected_name(base, index, total),
        renamed,
    })
}

/// Whether `file_name` could be a downloader-renamed shard of the split `base`/`total`: the same
/// core pattern with a suffix the parser tolerates. Used to tell "this file was renamed; put its
/// name back" from "this part does not exist" (issue #81).
pub fn looks_like_renamed_shard(file_name: &str, base: &str, index: u32, total: u32) -> bool {
    parse_shard_name(file_name).is_some_and(|s| s.renamed && s.base == base && s.index == index && s.total == total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shard(name: &str) -> ShardName {
        parse_shard_name(name).unwrap_or_else(|| panic!("{name:?} should parse"))
    }

    #[test]
    fn the_plain_core_pattern() {
        let s = shard("Model-Q4_K_M-00002-of-00005.gguf");
        assert_eq!((s.base.as_str(), s.index, s.total), ("Model-Q4_K_M", 2, 5));
        assert_eq!(s.expected, "Model-Q4_K_M-00002-of-00005.gguf");
        assert!(!s.renamed);
        // case does not matter for the extension or the separator's digits
        assert_eq!(shard("m-00001-of-00002.GGUF").index, 1);
    }

    #[test]
    fn downloader_suffixes_still_pair() {
        // the reported case (issue #81): IDM saved shard 2 as ...-00002-of-00002-2.gguf
        let s = shard("Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002-2.gguf");
        assert_eq!((s.base.as_str(), s.index, s.total), ("Qwen4-35B-A3B-UD-Q4_K_XL", 2, 2));
        assert_eq!(s.expected, "Qwen4-35B-A3B-UD-Q4_K_XL-00002-of-00002.gguf");
        assert!(s.renamed);
        for name in [
            "m-00002-of-00002 (1).gguf",
            "m-00002-of-00002(1).gguf",
            "m-00002-of-00002 [2].gguf",
            "m-00002-of-00002 copy.gguf",
            "m-00002-of-00002-copy.gguf",
            "m-00002-of-00002-00002-of-00002.gguf",
            "m-00002-of-00002-2 (1).gguf",
            "m-00002-of-00002-12.gguf",
        ] {
            let s = shard(name);
            assert_eq!((s.base.as_str(), s.index, s.total, s.renamed), ("m", 2, 2, true), "{name}");
            assert_eq!(s.expected, "m-00002-of-00002.gguf", "{name}");
        }
    }

    #[test]
    fn names_without_the_core_do_not_pair() {
        for name in [
            "model.gguf",
            "m-2-of-5.gguf",
            "m-00006-of-00005.gguf",
            "m-00000-of-00005.gguf",
            "m-00001-of-00002.safetensors",
            "-00001-of-00002.gguf",
            "m-0001-of-00002.gguf",
        ] {
            assert!(parse_shard_name(name).is_none(), "{name}");
        }
    }

    #[test]
    fn unmatched_or_misordered_brackets_do_not_panic() {
        for name in [
            "mmproj-[BF16]-[backup.gguf",
            "Qwen [Q4] (backup.gguf",
            "name ] [2.gguf",
            "name (1] [2.gguf",
            "name ) ( [.gguf",
        ] {
            assert!(parse_shard_name(name).is_none(), "{name}");
        }
        let s = shard("Qwen [Q4] (backup-00001-of-00002.gguf");
        assert_eq!((s.base.as_str(), s.index, s.total, s.renamed), ("Qwen [Q4] (backup", 1, 2, false));
    }

    #[test]
    fn a_renamed_copy_is_named_as_one() {
        assert!(looks_like_renamed_shard("m-00002-of-00002-2.gguf", "m", 2, 2));
        assert!(!looks_like_renamed_shard("m-00002-of-00002.gguf", "m", 2, 2), "the plain name is not a rename");
        assert!(!looks_like_renamed_shard("other-00002-of-00002-2.gguf", "m", 2, 2), "another split is not this one");
        assert!(!looks_like_renamed_shard("m-00001-of-00002-2.gguf", "m", 2, 2), "another part is not this one");
    }
}

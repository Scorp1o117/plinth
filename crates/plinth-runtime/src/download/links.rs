//! The public download links of a model, for "copy download link" (issue #80's low-cost path).
//!
//! A link is the address a download would request, built by the downloader's own
//! [`resolve_url`]: `{origin}/{repo}/resolve/{revision}/{file}`, percent-encoded per segment. Nothing is
//! probed here and no source is invented: the origin is Hugging Face's own, because a copy of a link is
//! not a mirror. A ModelScope source is a separate feature (#80) and is not pretended here.
//!
//! [`download_links`] puts the model file first and its companions after it, so the line order on the
//! clipboard is the order a person would fetch the files in.

use super::remote::resolve_url;
use crate::error::Result;

/// The origin every copied link uses: Hugging Face's own HTTPS address (`plinth_core::origin`), the one
/// that gets the token. A mirror is not baked into a link a user copies out of the app.
pub const LINK_ORIGIN: &str = plinth_core::origin::OFFICIAL_ORIGIN;

/// One repository file's resolve link on [`LINK_ORIGIN`], the same construction the download path uses.
pub fn resolve_link(repo: &str, revision: &str, file: &str) -> Result<String> {
    Ok(resolve_url(LINK_ORIGIN, repo, revision, file)?.to_string())
}

/// The links of `main` and its companions: the main file's own group first (a split model's shards in
/// part order), then every other path in the order it was given, each path once.
///
/// `files` is the set to link: the download plan's file list, or the repository paths of one model. A
/// companion that is not in `files` gets no link — nothing is guessed, so the copied list is exactly the
/// set the caller says it is. When `main` is not in `files` it still comes first, and an empty `main`
/// leaves the given order alone.
pub fn download_links(repo: &str, revision: &str, files: &[String], main: &str) -> Result<Vec<String>> {
    order(files, main).iter().map(|f| resolve_link(repo, revision, f)).collect()
}

/// The paths of `files`, the main file's group first, in the order the clipboard wants them.
fn order(files: &[String], main: &str) -> Vec<String> {
    let main = main.trim();
    let mut ordered: Vec<String> = Vec::with_capacity(files.len() + 1);
    if !main.is_empty() && !files.iter().any(|f| f == main) {
        ordered.push(main.to_string());
    }
    // Groups keep the order they first appear in; the main file's group moves in front of them.
    let mut groups: Vec<(String, String)> = Vec::new();
    for f in files {
        let key = group_key(f);
        if !groups.contains(&key) {
            groups.push(key);
        }
    }
    if !main.is_empty() {
        let own = group_key(main);
        groups.sort_by_key(|k| (*k != own) as u8);
    }
    for key in groups {
        let mut parts: Vec<(u32, &String)> = files
            .iter()
            .filter(|f| group_key(f) == key)
            .map(|f| (shard_index(f), f))
            .collect();
        parts.sort_by_key(|(i, _)| *i);
        for (_, f) in parts {
            if !ordered.iter().any(|o| o == f) {
                ordered.push(f.clone());
            }
        }
    }
    ordered
}

/// The directory and shard-free name of a path: the shards of one split model share a key, and two
/// same-named files in different folders do not.
fn group_key(path: &str) -> (String, String) {
    let (dir, name) = match path.rsplit_once('/') {
        Some((d, n)) => (d, n),
        None => ("", path),
    };
    match plinth_core::shard::parse_shard_name(name) {
        Some(s) => (dir.to_string(), s.base),
        None => (dir.to_string(), name.to_string()),
    }
}

/// The part number of a split file (`0` for a file that is not a shard), so a set is listed in part order
/// whatever order the caller had it in.
fn shard_index(path: &str) -> u32 {
    path.rsplit('/').next().and_then(plinth_core::shard::parse_shard_name).map(|s| s.index).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn a_single_file_model_is_one_link_on_the_official_host() {
        let links = download_links("unsloth/gemma-3-270m-it-GGUF", "main", &v(&["gemma-3-270m-it-Q4_K_M.gguf"]), "gemma-3-270m-it-Q4_K_M.gguf").unwrap();
        assert_eq!(links, ["https://huggingface.co/unsloth/gemma-3-270m-it-GGUF/resolve/main/gemma-3-270m-it-Q4_K_M.gguf"]);
    }

    #[test]
    fn a_split_model_lists_its_shards_in_part_order_after_the_main_file() {
        // the listing arrives in whatever order the caller read it in; the first part is the model
        let files = v(&["big-00003-of-00003.gguf", "big-00001-of-00003.gguf", "big-00002-of-00003.gguf"]);
        let links = download_links("o/big-GGUF", "main", &files, "big-00001-of-00003.gguf").unwrap();
        assert_eq!(
            links,
            [
                "https://huggingface.co/o/big-GGUF/resolve/main/big-00001-of-00003.gguf",
                "https://huggingface.co/o/big-GGUF/resolve/main/big-00002-of-00003.gguf",
                "https://huggingface.co/o/big-GGUF/resolve/main/big-00003-of-00003.gguf",
            ]
        );
    }

    #[test]
    fn a_projector_ple_table_and_tokenizer_follow_the_model_and_nothing_is_duplicated() {
        // a Strata package: the pack, its PLE table, the four tokenizer files, and the picture companion
        let files = v(&[
            "tokenizer/tokenizer.json",
            "Qwen4-35B-A3B-Vision.strata",
            "Qwen4-35B-A3B-Compact-abliterated.strata",
            "tokenizer/chat_template.jinja",
            "Qwen4-35B-A3B-PLE-Q4.gguf",
            "tokenizer/tokenizer_config.json",
            "tokenizer/generation_config.json",
            "mmproj-F16.gguf",
        ]);
        let links = download_links("SC117/Qwen4-35B-A3B-abliterated", "main", &files, "Qwen4-35B-A3B-Compact-abliterated.strata").unwrap();
        assert_eq!(links[0], "https://huggingface.co/SC117/Qwen4-35B-A3B-abliterated/resolve/main/Qwen4-35B-A3B-Compact-abliterated.strata");
        assert_eq!(links.len(), 8, "every path once, the model first: {links:?}");
        assert_eq!(links.iter().filter(|l| l.ends_with("/Qwen4-35B-A3B-Compact-abliterated.strata")).count(), 1);
        for name in ["mmproj-F16.gguf", "Qwen4-35B-A3B-PLE-Q4.gguf", "tokenizer/tokenizer.json", "tokenizer/chat_template.jinja"] {
            assert!(links.iter().any(|l| l.ends_with(&format!("/{name}"))), "{name} is missing from {links:?}");
        }
        // a companion that is not in the list gets no link: no address is invented
        let only_pack = download_links("o/r", "main", &v(&["a.strata"]), "a.strata").unwrap();
        assert_eq!(only_pack.len(), 1);
    }

    #[test]
    fn spaces_and_unicode_are_encoded_per_segment_the_way_the_downloader_encodes_them() {
        let link = resolve_link("Qwen/Qwen3 0.6B", "refs/pr/1", "sub dir/model #1 模型.gguf").unwrap();
        assert_eq!(
            link,
            "https://huggingface.co/Qwen/Qwen3%200.6B/resolve/refs%2Fpr%2F1/sub%20dir/model%20%231%20%E6%A8%A1%E5%9E%8B.gguf"
        );
        // and through a list, with the main file that is not in the set still first
        let files = v(&["sub dir/other ü.gguf"]);
        let links = download_links("Qwen/Qwen3 0.6B", "main", &files, "sub dir/model #1 模型.gguf").unwrap();
        assert_eq!(links.len(), 2);
        assert!(links[0].ends_with("/model%20%231%20%E6%A8%A1%E5%9E%8B.gguf"), "{links:?}");
        assert!(links[1].ends_with("/other%20%C3%BC.gguf"), "{links:?}");
    }

    #[test]
    fn an_empty_set_is_no_links_and_no_main_keeps_the_given_order() {
        assert!(download_links("o/r", "main", &[], "").unwrap().is_empty());
        let files = v(&["b.gguf", "a.gguf"]);
        assert_eq!(order(&files, ""), files);
    }
}

//! Strict identity matching for adopting a recorded instance for a selected library row.
//!
//! The prepare wizard and the workbench may hand a start to an existing instance only when the
//! instance's `model.library_id` is the exact live library row id of the file the person selected.
//! That id carries the repository (`owner/repo`), the row folder (`main`, a commit, `imported`),
//! and the file path with its extension. Matching on a repository prefix, a file stem, or a size
//! alone would cross repositories, revisions, or formats (for example `.gguf` and `.ninfer` with
//! the same stem), and could start different bytes than the selected file.

use std::path::Path;

fn plain_component(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', ':', '\0'])
}

/// A library row file id: `owner/repo/<folder>/<file path>`. Every folder component is one plain
/// name; the file path may contain plain subfolders. This is the same shape the library listing
/// writes and `instances::model::resolve` accepts.
pub fn valid_row_id(id: &str) -> bool {
    let mut parts = id.split('/');
    let (Some(owner), Some(repo), Some(folder)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if !plain_component(owner) || !plain_component(repo) || !plain_component(folder) {
        return false;
    }
    let mut saw_file = false;
    for part in parts {
        if !plain_component(part) {
            return false;
        }
        saw_file = true;
    }
    saw_file
}

/// The exact live listing id for a selected file in one repository row.
pub fn exact_row_id(repo: &str, folder: &str, file: &str) -> Option<String> {
    let mut repo_parts = repo.split('/');
    let (Some(owner), Some(name), None) = (repo_parts.next(), repo_parts.next(), repo_parts.next()) else {
        return None;
    };
    if !plain_component(owner) || !plain_component(name) || !plain_component(folder) {
        return None;
    }
    let file_ok = !file.is_empty() && file.split('/').all(plain_component);
    if !file_ok {
        return None;
    }
    Some(format!("{owner}/{name}/{folder}/{file}"))
}

/// Whether a recorded instance's model is exactly the selected library row file.
///
/// `expected_library_id` is the live listing id of the selected file. The recorded id must be
/// that same id (so repository, revision folder, relative path and extension all agree), the
/// recorded file name must be the exact basename including its extension, and the size must match
/// when the selection states one. Content hashes are compared when both sides carry one.
pub fn matches_selected_row(
    record_library_id: &str,
    record_name: &str,
    record_size_bytes: u64,
    record_sha256: Option<&str>,
    expected_library_id: &str,
    selected_size_bytes: Option<u64>,
    selected_sha256: Option<&str>,
) -> bool {
    if !valid_row_id(record_library_id) || !valid_row_id(expected_library_id) {
        return false;
    }
    // Exact listing ids: on a case-sensitive volume `Model.gguf` and `model.gguf` are two
    // different files, so folding case here could start the other row's recorded instance.
    if record_library_id != expected_library_id {
        return false;
    }
    let expected_name = expected_library_id.rsplit('/').next().unwrap_or("");
    if expected_name.is_empty() || record_name != expected_name {
        return false;
    }
    // The row id and the recorded name both carry the extension; keep an explicit check so a
    // record with the right id but a renamed extension (or a missing one) is never adopted.
    let expected_ext = Path::new(expected_name).extension().and_then(|e| e.to_str());
    let record_ext = Path::new(record_name).extension().and_then(|e| e.to_str());
    if expected_ext.is_none() || record_ext.is_none() || record_ext.unwrap() != expected_ext.unwrap() {
        return false;
    }
    if let Some(size) = selected_size_bytes {
        if record_size_bytes != size {
            return false;
        }
    }
    if let (Some(record), Some(selected)) = (
        record_sha256.map(str::trim).filter(|s| !s.is_empty()),
        selected_sha256.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        if !record.eq_ignore_ascii_case(selected) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf";
    const NAME: &str = "Qwen3-0.6B-Q8_0.gguf";
    const SHA: &str = "9f2c000000000000000000000000000000000000000000000000000000000000";

    #[test]
    fn a_legal_exact_row_match_is_adopted() {
        assert!(matches_selected_row(ID, NAME, 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        // Distinct case is a distinct listing row: never adopt the other file's instance.
        assert!(!matches_selected_row(
            "qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-q8_0.GGUF",
            "Qwen3-0.6B-q8_0.GGUF",
            639_446_688,
            None,
            ID,
            Some(639_446_688),
            None,
        ));
        assert!(!matches_selected_row(
            "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.GGUF",
            "Qwen3-0.6B-Q8_0.GGUF",
            639_446_688,
            None,
            ID,
            Some(639_446_688),
            None,
        ));
    }

    #[test]
    fn a_repository_conflict_is_never_adopted() {
        let other = "Other/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf";
        assert!(!matches_selected_row(other, NAME, 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
    }

    #[test]
    fn a_revision_conflict_is_never_adopted() {
        let old = "Qwen/Qwen3-0.6B-GGUF/v1/Qwen3-0.6B-Q8_0.gguf";
        assert!(!matches_selected_row(old, NAME, 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        let pinned = format!("Qwen/Qwen3-0.6B-GGUF/{}/Qwen3-0.6B-Q8_0.gguf", "a".repeat(40));
        assert!(!matches_selected_row(&pinned, NAME, 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
    }

    #[test]
    fn an_extension_conflict_is_never_adopted() {
        let pack = "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.ninfer";
        assert!(!matches_selected_row(pack, "Qwen3-0.6B-Q8_0.ninfer", 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        // A record whose id is right but whose recorded name carries another extension is inconsistent.
        assert!(!matches_selected_row(ID, "Qwen3-0.6B-Q8_0.ninfer", 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        // The same stem without an extension is not the same file either.
        assert!(!matches_selected_row(ID, "Qwen3-0.6B-Q8_0", 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
    }

    #[test]
    fn a_size_or_content_conflict_is_never_adopted() {
        assert!(!matches_selected_row(ID, NAME, 1, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        assert!(!matches_selected_row(ID, NAME, 639_446_688, Some("aaaa"), ID, Some(639_446_688), Some(SHA)));
    }

    #[test]
    fn a_legal_pinned_commit_row_match_is_adopted() {
        // A downloaded commit folder is a real row: the exact 40-hex folder, name, size and hash are adopted, while
        // the same file under another folder is not.
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let pinned = format!("Qwen/Qwen3-0.6B-GGUF/{commit}/{NAME}");
        assert!(matches_selected_row(&pinned, NAME, 639_446_688, Some(SHA), &pinned, Some(639_446_688), Some(SHA)));
        assert!(!matches_selected_row(ID, NAME, 639_446_688, Some(SHA), &pinned, Some(639_446_688), Some(SHA)));
        let other_commit = format!("Qwen/Qwen3-0.6B-GGUF/{}/{NAME}", "b".repeat(40));
        assert!(!matches_selected_row(&other_commit, NAME, 639_446_688, Some(SHA), &pinned, Some(639_446_688), Some(SHA)));
    }

    #[test]
    fn a_same_name_file_in_another_subfolder_or_library_is_not_adopted() {
        let nested = "Qwen/Qwen3-0.6B-GGUF/main/extra/Qwen3-0.6B-Q8_0.gguf";
        assert!(!matches_selected_row(nested, NAME, 639_446_688, Some(SHA), ID, Some(639_446_688), Some(SHA)));
        assert!(!matches_selected_row("Other/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf", NAME, 639_446_688, Some(SHA), ID, None, None));
    }

    #[test]
    fn row_ids_with_traversal_or_wrong_shape_are_refused() {
        assert_eq!(exact_row_id("Qwen/Qwen3-0.6B-GGUF", "main", "sub/model.gguf").as_deref(), Some("Qwen/Qwen3-0.6B-GGUF/main/sub/model.gguf"));
        assert_eq!(exact_row_id("Qwen/Qwen3-0.6B-GGUF", "main", "../model.gguf"), None);
        assert!(!valid_row_id("Qwen/Qwen3-0.6B-GGUF/main"));
        assert!(!valid_row_id("../Qwen/main/model.gguf"));
        assert!(!matches_selected_row(ID, NAME, 639_446_688, Some(SHA), "Qwen/Qwen3-0.6B-GGUF/../model.gguf", Some(639_446_688), Some(SHA)));
    }
}

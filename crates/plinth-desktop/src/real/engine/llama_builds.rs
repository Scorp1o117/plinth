//! Read-only version/backend rows for llama.cpp in `engine_list`.
//!
//! The rows are built from the installed builds already read by the engine list;
//! they deliberately carry no paths and make no active/previous claim.

use serde_json::{json, Value};

pub(super) fn rows<'a>(have: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<Value> {
    have.into_iter()
        .map(|(version, backend)| json!({ "version": version, "backend": backend }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_keep_all_versions_and_backends_without_paths_or_marks() {
        let have = [("b12971", "cuda12"), ("b12971", "cuda13"), ("b100", "cpu")];
        let rows = rows(have);
        assert_eq!(
            rows,
            vec![
                json!({ "version": "b12971", "backend": "cuda12" }),
                json!({ "version": "b12971", "backend": "cuda13" }),
                json!({ "version": "b100", "backend": "cpu" }),
            ]
        );
        for row in &rows {
            let object = row.as_object().expect("a build row is an object");
            assert_eq!(object.len(), 2, "only version and backend are published: {row}");
            assert!(object.contains_key("version") && object.contains_key("backend"));
            let text = row.to_string();
            assert!(!text.contains("root") && !text.contains("server_exe") && !text.contains("active") && !text.contains("previous"));
        }
    }

    #[test]
    fn rows_empty_stays_empty() {
        let have: [(&str, &str); 0] = [];
        assert!(rows(have).is_empty());
    }
}

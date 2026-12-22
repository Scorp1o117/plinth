//! Read-only active/previous role flags for `engine_list` build rows.
//!
//! Roles come only from exact, unique directory identities in a parsed `active.json`.
//! Missing, unreadable, conflicting or ambiguous pointers leave every role false, and
//! the order of the build rows is never used as evidence.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Roles {
    pub(super) active: bool,
    pub(super) previous: bool,
}

const NONE: Roles = Roles { active: false, previous: false };

pub(super) fn flags(folders: &[&str], pointer: Option<(&str, Option<&str>)>) -> Vec<Roles> {
    let mut out = vec![NONE; folders.len()];
    let Some((active, previous)) = pointer else { return out; };
    // A pointer naming one folder for both roles is contradictory: label neither role.
    if previous.is_some_and(|p| p == active) { return out; }
    let unique = |folder: &str| -> Option<usize> {
        let mut hits = folders.iter().enumerate().filter(|(_, f)| **f == folder);
        let first = hits.next()?;
        hits.next().is_none().then_some(first.0)
    };
    if !active.is_empty() {
        if let Some(i) = unique(active) {
            out[i].active = true;
        }
    }
    if let Some(prev) = previous.filter(|p| !p.is_empty()) {
        if let Some(i) = unique(prev) {
            out[i].previous = true;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(active: bool, previous: bool) -> Roles {
        Roles { active, previous }
    }

    #[test]
    fn exact_folder_flags_are_not_taken_from_row_order() {
        let forward = ["0.1.80-cuda13", "0.1.80-cuda12"];
        let backward = ["0.1.80-cuda12", "0.1.80-cuda13"];
        let ptr = Some(("0.1.80-cuda12", Some("0.1.80-cuda13")));
        assert_eq!(flags(&forward, ptr), vec![pair(false, true), pair(true, false)]);
        assert_eq!(flags(&backward, ptr), vec![pair(true, false), pair(false, true)]);
        assert_eq!(flags(&forward, Some(("0.1.80-cuda12", None))), vec![pair(false, false), pair(true, false)]);
    }

    #[test]
    fn missing_or_broken_pointer_and_empty_list_mark_nothing() {
        let folders = ["0.1.80-cuda12", "0.1.80-cuda13"];
        assert_eq!(flags(&folders, None), vec![pair(false, false), pair(false, false)]);
        assert_eq!(flags(&[], Some(("0.1.80-cuda12", Some("0.1.80-cuda13")))), Vec::<Roles>::new());
        assert_eq!(flags(&folders, Some(("", None))), vec![pair(false, false), pair(false, false)]);
        assert_eq!(flags(&folders, Some(("", Some("")))), vec![pair(false, false), pair(false, false)]);
    }

    #[test]
    fn missing_targets_and_conflicts_are_not_guessed() {
        let folders = ["0.1.80-cuda12", "0.1.80-cuda13"];
        // Active target gone, previous still exact: only previous is known.
        assert_eq!(flags(&folders, Some(("0.1.80-missing", Some("0.1.80-cuda13")))), vec![pair(false, false), pair(false, true)]);
        // Previous target gone, active still exact: only active is known.
        assert_eq!(flags(&folders, Some(("0.1.80-cuda12", Some("0.1.80-missing")))), vec![pair(true, false), pair(false, false)]);
        // Same folder for active and previous is a conflict, not a role claim.
        assert_eq!(flags(&folders, Some(("0.1.80-cuda12", Some("0.1.80-cuda12")))), vec![pair(false, false), pair(false, false)]);
        // Version/backend-like duplicates are not folder identities and must not match.
        assert_eq!(flags(&folders, Some(("0.1.80-cuda12-suffix", None))), vec![pair(false, false), pair(false, false)]);
    }

    #[test]
    fn duplicate_directory_identity_is_ambiguous_without_using_position() {
        let folders = ["same-folder", "same-folder", "other"];
        assert_eq!(flags(&folders, Some(("same-folder", Some("other")))), vec![pair(false, false), pair(false, false), pair(false, true)]);
        assert_eq!(flags(&folders, Some(("same-folder", None))), vec![pair(false, false), pair(false, false), pair(false, false)]);
    }
}

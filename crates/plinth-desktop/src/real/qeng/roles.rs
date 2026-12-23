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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Reading<'a> {
    Absent,
    Broken,
    Present { active: &'a str, previous: Option<&'a str> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Assessment {
    pub(super) roles: Vec<Roles>,
    pub(super) active_state: &'static str,
    pub(super) previous_state: &'static str,
}

fn unique(folders: &[&str], folder: &str) -> Option<usize> {
    let mut hits = folders.iter().enumerate().filter(|(_, f)| **f == folder);
    let first = hits.next()?;
    hits.next().is_none().then_some(first.0)
}

/// Resolve both role flags and the read-only pointer states from exact folder identities.
pub(super) fn assess(folders: &[&str], reading: Reading<'_>) -> Assessment {
    let none = vec![NONE; folders.len()];
    match reading {
        Reading::Absent => Assessment { roles: none, active_state: "absent", previous_state: "absent" },
        Reading::Broken => Assessment { roles: none, active_state: "broken", previous_state: "broken" },
        Reading::Present { active, previous } => {
            let active_index = if active.is_empty() { None } else { unique(folders, active) };
            let active_state = if active_index.is_some() { "resolved" } else { "missing" };
            if previous.is_some_and(|p| p == active) {
                return Assessment { roles: none, active_state, previous_state: "same_as_active" };
            }
            let previous_index = previous.filter(|p| !p.is_empty()).and_then(|p| unique(folders, p));
            let previous_state = match previous {
                None | Some("") => "absent",
                Some(_) if previous_index.is_some() => "resolved",
                Some(_) => "missing",
            };
            let mut roles = none;
            if let Some(i) = active_index {
                roles[i].active = true;
            }
            if let Some(i) = previous_index {
                roles[i].previous = true;
            }
            Assessment { roles, active_state, previous_state }
        }
    }
}

pub(super) fn flags(folders: &[&str], pointer: Option<(&str, Option<&str>)>) -> Vec<Roles> {
    let reading = match pointer {
        None => Reading::Absent,
        Some((active, previous)) => Reading::Present { active, previous },
    };
    assess(folders, reading).roles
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

    #[test]
    fn states_distinguish_absent_broken_and_missing_targets() {
        let folders = ["0.1.80-cuda12", "0.1.80-cuda13"];
        assert_eq!(
            assess(&folders, Reading::Absent),
            Assessment { roles: vec![NONE; 2], active_state: "absent", previous_state: "absent" }
        );
        assert_eq!(
            assess(&folders, Reading::Broken),
            Assessment { roles: vec![NONE; 2], active_state: "broken", previous_state: "broken" }
        );
        assert_eq!(
            assess(&folders, Reading::Present { active: "0.1.80-cuda12", previous: Some("0.1.80-missing") }),
            Assessment {
                roles: vec![pair(true, false), pair(false, false)],
                active_state: "resolved",
                previous_state: "missing",
            }
        );
        assert_eq!(
            assess(&folders, Reading::Present { active: "0.1.80-missing", previous: Some("0.1.80-cuda13") }),
            Assessment {
                roles: vec![pair(false, false), pair(false, true)],
                active_state: "missing",
                previous_state: "resolved",
            }
        );
        assert_eq!(
            assess(&folders, Reading::Present { active: "0.1.80-cuda12", previous: None }),
            Assessment {
                roles: vec![pair(true, false), pair(false, false)],
                active_state: "resolved",
                previous_state: "absent",
            }
        );
        assert_eq!(
            assess(&folders, Reading::Present { active: "0.1.80-cuda12", previous: Some("0.1.80-cuda12") }),
            Assessment {
                roles: vec![NONE; 2],
                active_state: "resolved",
                previous_state: "same_as_active",
            }
        );
        assert_eq!(
            assess(&folders, Reading::Present { active: "0.1.80-cuda12", previous: Some("") }),
            Assessment {
                roles: vec![pair(true, false), pair(false, false)],
                active_state: "resolved",
                previous_state: "absent",
            }
        );
    }
}

//! Known issues per engine version (`data/known-issues.json`) and whether a newer build clears them.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::types::EngineId;

const DATA: &str = include_str!("../../data/known-issues.json");

/// The label the UI shows next to an issue that the newest build clears.
pub const FIXED_UPSTREAM_ZH: &str = "上游已修复";
pub const FIXED_UPSTREAM_EN: &str = "Fixed upstream";

#[derive(Debug, Clone, Deserialize)]
pub struct KnownIssue {
    pub id: String,
    pub engine: EngineId,
    pub title: String,
    #[serde(default)]
    pub title_zh: String,
    pub plain: String,
    #[serde(default)]
    pub plain_zh: String,
    pub affects: Affects,
    /// A build at least this new has the fix.
    #[serde(default)]
    pub fixed_in: Option<String>,
    /// The newest release notes mentioning any of these strings (case-insensitive) say it is fixed.
    #[serde(default)]
    pub fixed_when_notes_mention: Vec<String>,
    #[serde(default)]
    pub link: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Affects {
    /// Versions up to and including this one have the problem.
    pub up_to: String,
    /// Builds whose commit starts with one of these do not (hand-made builds with the fix).
    #[serde(default)]
    pub unaffected_commits: Vec<String>,
}

#[derive(Deserialize)]
struct File {
    issues: Vec<KnownIssue>,
}

pub fn all() -> Vec<KnownIssue> {
    serde_json::from_str::<File>(DATA).expect("data/known-issues.json is valid").issues
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueState {
    /// Still a problem in the newest build.
    Open,
    /// The newest build clears it. The UI shows "上游已修复".
    FixedUpstream,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IssueStatus {
    pub id: String,
    pub title: String,
    pub title_zh: String,
    pub plain: String,
    pub plain_zh: String,
    pub link: Option<String>,
    pub state: IssueState,
    /// "上游已修复" when `state` is `fixed_upstream`.
    pub badge_zh: Option<String>,
    pub badge_en: Option<String>,
    /// The installed build has the problem.
    pub installed_affected: bool,
    /// What clears it, in words (set when `state` is `fixed_upstream`).
    pub cleared_by: Option<String>,
}

/// `b12971` -> (b, [12971]); `v0.2.20-poly.11` -> (v, [0, 2, 20, 11]).
fn key(v: &str) -> (char, Vec<u64>) {
    let t = v.trim();
    let class = if t.starts_with('b') && t[1..].starts_with(|c: char| c.is_ascii_digit()) { 'b' } else { 'v' };
    let mut nums = Vec::new();
    let mut cur = String::new();
    for c in t.chars() {
        if c.is_ascii_digit() {
            cur.push(c);
        } else if !cur.is_empty() {
            nums.push(cur.parse().unwrap_or(0));
            cur.clear();
        }
    }
    if !cur.is_empty() {
        nums.push(cur.parse().unwrap_or(0));
    }
    (class, nums)
}

/// Compares two version strings of the same kind (`b12971` build numbers, or dotted versions).
/// `None` when they are of different kinds or contain no number.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let ((ca, na), (cb, nb)) = (key(a), key(b));
    if ca != cb || na.is_empty() || nb.is_empty() {
        return None;
    }
    let n = na.len().max(nb.len());
    for i in 0..n {
        let (x, y) = (na.get(i).copied().unwrap_or(0), nb.get(i).copied().unwrap_or(0));
        if x != y {
            return Some(x.cmp(&y));
        }
    }
    Some(Ordering::Equal)
}

fn mentions(notes: &str, needles: &[String]) -> Option<String> {
    let lower = notes.to_ascii_lowercase();
    needles.iter().find(|n| lower.contains(&n.to_ascii_lowercase())).cloned()
}

/// The issues of `engine`, judged against what is installed and what the newest release offers.
pub fn evaluate(
    issues: &[KnownIssue],
    engine: EngineId,
    installed: Option<(&str, Option<&str>)>,
    latest_version: Option<&str>,
    latest_notes: Option<&str>,
) -> Vec<IssueStatus> {
    issues
        .iter()
        .filter(|i| i.engine == engine)
        .map(|i| {
            let installed_affected = installed.is_some_and(|(v, commit)| {
                compare_versions(v, &i.affects.up_to).is_some_and(|o| o != Ordering::Greater)
                    && !commit.is_some_and(|c| i.affects.unaffected_commits.iter().any(|u| !u.is_empty() && c.starts_with(u.as_str())))
            });
            let by_version = i
                .fixed_in
                .as_deref()
                .zip(latest_version)
                .filter(|(fixed, latest)| compare_versions(latest, fixed).is_some_and(|o| o != Ordering::Less))
                .map(|(fixed, _)| format!("{fixed} or newer contains the fix"));
            let past_range = latest_version
                .filter(|l| compare_versions(l, &i.affects.up_to) == Some(Ordering::Greater))
                .map(|l| format!("{l} is newer than {}, the last version with the problem", i.affects.up_to));
            let by_notes = latest_notes.and_then(|n| mentions(n, &i.fixed_when_notes_mention)).map(|m| format!("the release notes of the newest build mention {m}"));
            let cleared_by = by_version.or(by_notes).or(past_range);
            let fixed = cleared_by.is_some();
            IssueStatus {
                id: i.id.clone(),
                title: i.title.clone(),
                title_zh: i.title_zh.clone(),
                plain: i.plain.clone(),
                plain_zh: i.plain_zh.clone(),
                link: i.link.clone(),
                state: if fixed { IssueState::FixedUpstream } else { IssueState::Open },
                badge_zh: fixed.then(|| FIXED_UPSTREAM_ZH.to_string()),
                badge_en: fixed.then(|| FIXED_UPSTREAM_EN.to_string()),
                installed_affected,
                cleared_by,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basalt() -> Vec<KnownIssue> {
        all()
    }

    #[test]
    fn data_file_parses_and_has_the_basalt_issue() {
        let v = basalt();
        let i = v.iter().find(|i| i.engine == EngineId::Basalt).expect("basalt issue");
        assert!(i.plain.contains("#1258"));
        assert!(i.fixed_when_notes_mention.iter().any(|m| m == "#1258"));
    }

    #[test]
    fn version_comparison() {
        use Ordering::*;
        assert_eq!(compare_versions("b12977", "b12971"), Some(Greater));
        assert_eq!(compare_versions("v0.7.0", "v0.6.2"), Some(Greater));
        assert_eq!(compare_versions("v0.7", "v0.7.0"), Some(Equal));
        assert_eq!(compare_versions("v0.2.20-poly.11", "v0.2.20-poly.10-hotfix"), Some(Greater));
        assert_eq!(compare_versions("b1", "v1"), None);
        assert_eq!(compare_versions("b9", "b10"), Some(Less));
    }

    #[test]
    fn open_until_a_newer_release_or_the_notes_clear_it() {
        let v = basalt();
        let open = evaluate(&v, EngineId::Basalt, Some(("v0.6.2", Some("5772b8e84038"))), Some("v0.6.2"), Some("Fixes and speedups (#1300)"));
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].state, IssueState::Open);
        assert!(open[0].badge_zh.is_none());
        assert!(!open[0].installed_affected, "the hand-made build has the fix");

        let fixed = evaluate(&v, EngineId::Basalt, Some(("v0.6.2", Some("5772b8e84038"))), Some("v0.6.2"), Some("layer groups: merge of PR #1258"));
        assert_eq!(fixed[0].state, IssueState::FixedUpstream);
        assert_eq!(fixed[0].badge_zh.as_deref(), Some("上游已修复"));
        assert!(fixed[0].cleared_by.as_deref().unwrap().contains("#1258"));
    }

    #[test]
    fn a_version_beyond_the_affected_range_clears_it() {
        let v = basalt();
        let s = evaluate(&v, EngineId::Basalt, Some(("v0.6.1", None)), Some("v0.7.0"), None);
        assert_eq!(s[0].state, IssueState::FixedUpstream);
        assert!(s[0].installed_affected);
        // other engines see nothing
        assert!(evaluate(&v, EngineId::LlamaCpp, None, None, None).is_empty());
    }

    #[test]
    fn fixed_in_version_clears() {
        let mut v = basalt();
        v[0].fixed_in = Some("v0.7.2".into());
        v[0].affects.up_to = "v9.9.9".into();
        v[0].fixed_when_notes_mention.clear();
        assert_eq!(evaluate(&v, EngineId::Basalt, None, Some("v0.7.1"), None)[0].state, IssueState::Open);
        assert_eq!(evaluate(&v, EngineId::Basalt, None, Some("v0.7.2"), None)[0].state, IssueState::FixedUpstream);
    }
}

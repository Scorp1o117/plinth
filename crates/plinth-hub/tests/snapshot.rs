//! The snapshot that ships with the app (`data/catalog.json`) covers every repository of the two top lists it names:
//! each one has an entry or a failure record with a reason. A snapshot that leaves repositories without a result fails here.

use plinth_hub::catalog::Catalog;

fn shipped() -> Catalog {
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/data/catalog.json")).expect("data/catalog.json");
    Catalog::from_json(&bytes).expect("catalog.json parses")
}

#[test]
fn every_repository_of_the_two_top_lists_has_an_entry_or_a_reason() {
    let c = shipped();
    let cov = c.coverage();
    assert!(cov.missing.is_empty(), "listed repositories without any result: {:?}", cov.missing);
    assert_eq!(cov.with_entry + cov.failed, cov.listed);
    assert_eq!(cov.with_entry, c.entries.len(), "an entry for a repository that no list names");
    assert_eq!(cov.failed, c.failures.len(), "a failure record for a repository that no list names, or two for one repository");
    assert_eq!(c.stats.repos_listed, cov.listed);
}

#[test]
fn the_snapshot_names_its_date_its_list_size_and_stayed_inside_its_read_limit() {
    let c = shipped();
    assert!(c.stats.top_per_list >= 50, "the snapshot was made from the top {} of each list", c.stats.top_per_list);
    assert!(c.trending.len() <= c.stats.top_per_list && c.top_downloads.len() <= c.stats.top_per_list);
    assert!(c.trending.len() >= 50 && c.top_downloads.len() >= 50, "{} trending, {} downloads", c.trending.len(), c.top_downloads.len());
    assert_eq!(c.generated_date.len(), 10, "{}", c.generated_date);
    assert!(c.stats.max_bytes > 0 && c.stats.bytes_read <= c.stats.max_bytes, "read {} of {}", c.stats.bytes_read, c.stats.max_bytes);
    assert!(!c.stats.stopped_by_budget);
    assert!(c.failures.iter().all(|f| f.error.trim().len() > 10), "every failure says why");
}

//! What `cloud` and `vcs_integration` pretended in 0.1.6, seen through the
//! entry points that existed then. Every test here failed on that code.
#![allow(deprecated)]

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
use legalis_diff::cloud::{CloudBackend, CloudStorage, CloudStorageConfig};
use legalis_diff::diff;
use legalis_diff::vcs_integration::{
    MergeStrategy, PullRequest, PullRequestState, StatuteGitRepository, generate_blame,
    merge_statutes,
};
use legalis_net::test_util::blob::MockS3;

fn statute(title: &str) -> Statute {
    Statute::new("law", title, Effect::new(EffectType::Grant, "Benefit"))
}

fn adult() -> Condition {
    Condition::age(ComparisonOp::GreaterOrEqual, 18)
}

fn repository() -> StatuteGitRepository {
    StatuteGitRepository::new(std::env::temp_dir().join("legalis-never-written"))
}

#[test]
fn debug_output_shows_no_secret() {
    let backends = [
        CloudBackend::S3 {
            bucket: "b".into(),
            region: "r".into(),
            access_key: "id".into(),
            secret_key: "hunter2".into(),
            endpoint: None,
        },
        CloudBackend::Azure {
            account_name: "a".into(),
            container: "c".into(),
            account_key: "hunter2".into(),
            endpoint: None,
        },
        CloudBackend::GCS {
            bucket: "b".into(),
            project_id: "p".into(),
            credentials_json: "{\"private_key\":\"hunter2\"}".into(),
        },
    ];
    for backend in backends {
        let config = CloudStorageConfig {
            backend,
            ..CloudStorageConfig::default()
        };
        assert!(!format!("{config:?}").contains("hunter2"), "{config:?}");
    }
}

#[test]
fn storing_without_credentials_is_an_error() {
    let change = diff(&statute("Old"), &statute("New")).unwrap();
    let mut storage = CloudStorage::new(CloudStorageConfig {
        encryption: false,
        ..CloudStorageConfig::default()
    });
    let error = storage.store("key", &change).unwrap_err();
    assert!(error.is_not_configured(), "{error}");
}

#[test]
fn a_stored_diff_reaches_the_bucket_and_outlives_the_cache() {
    let s3 = MockS3::start("eu-west-1", "diffs", "AKID", "secret").unwrap();
    let mut storage = CloudStorage::new(CloudStorageConfig {
        backend: CloudBackend::S3 {
            bucket: "diffs".into(),
            region: "eu-west-1".into(),
            access_key: "AKID".into(),
            secret_key: "secret".into(),
            endpoint: Some(s3.endpoint()),
        },
        compression: false,
        encryption: false,
        cache_ttl: 0,
    });
    let change = diff(&statute("Old"), &statute("New")).unwrap();
    storage.store("key", &change).unwrap();
    assert!(s3.object("key").is_some());
    assert!(storage.retrieve("key").unwrap().is_some());
}

#[test]
fn commits_of_one_second_have_different_ids() {
    let mut repo = repository();
    let ids: std::collections::BTreeSet<String> = (0..20)
        .map(|i| repo.commit(statute(&format!("Title {i}")), "change", "alice"))
        .collect();
    assert_eq!(ids.len(), 20);
    assert!(ids.iter().all(|id| id.len() == 40), "{ids:?}");
}

#[test]
fn branches_are_isolated() {
    let mut repo = repository();
    repo.commit(statute("One"), "first", "alice");
    repo.create_branch("feature", None).unwrap();
    repo.commit(statute("Main"), "on main", "alice");
    let mut other = statute("Other");
    other.id = "other".to_string();
    repo.commit(other, "another statute moves the head", "alice");
    repo.checkout("feature").unwrap();
    repo.commit(statute("Feature"), "on feature", "bob");

    let comparison = repo.compare_branches("law", "main", "feature").unwrap();
    let title = &comparison.diff.changes[0];
    assert_eq!(title.old_value.as_deref(), Some("Main"));
    assert_eq!(title.new_value.as_deref(), Some("Feature"));
    assert!(repo.compare_branches("other", "main", "feature").is_err());
}

#[test]
fn blame_names_the_author_of_each_part() {
    let mut repo = repository();
    repo.commit(statute("Old"), "enact", "alice");
    repo.commit(
        statute("Old").with_precondition(adult()),
        "adults only",
        "carol",
    );
    repo.commit(statute("New").with_precondition(adult()), "rename", "bob");
    let blame = generate_blame(&repo, "law").unwrap();
    let author = |target: &str| {
        blame
            .entries
            .iter()
            .find(|entry| entry.target == target)
            .map(|entry| entry.author.as_str())
    };
    assert_eq!(author("Title"), Some("bob"));
    assert_eq!(author("Precondition #1"), Some("carol"));
    assert_eq!(author("Effect"), Some("alice"));
}

#[test]
fn different_preconditions_do_not_merge_silently() {
    let ours = statute("Law").with_precondition(adult());
    let theirs = statute("Law");
    let result = merge_statutes(&ours, &theirs, MergeStrategy::Auto);
    assert!(!result.success);
    assert_eq!(result.conflicts.len(), 1);
    assert!(result.merged_statute.is_none());
}

#[test]
fn a_pull_request_is_not_merged_by_saying_so() {
    let mut request = PullRequest::new("1", "Title", "Text", "feature", "main", "alice");
    request.merge();
    assert_eq!(request.state, PullRequestState::Open);
}

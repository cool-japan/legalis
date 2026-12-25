use super::*;
use crate::ServiceResult;
use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
use legalis_crypto::sign::{SignatureAlgorithm, SigningKey, TrustStore, Validity};
use proptest::prelude::*;

fn statute(id: &str, title: &str, effect: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, effect))
}

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp(seconds, 0).unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn entry(title: &str, effect: &str) -> StatuteEntry {
    let mut e = StatuteEntry::new(statute("S1", title, effect), "JP");
    e.created_at = at(0);
    e.modified_at = at(0);
    e
}

/// `VersionControlManager::commit` with its `String` error as a
/// `ServiceError`.
trait CommitExt {
    fn c(
        &mut self,
        branch: &str,
        id: &str,
        entry: StatuteEntry,
        message: &str,
    ) -> ServiceResult<Uuid>;
}

impl CommitExt for VersionControlManager {
    fn c(
        &mut self,
        branch: &str,
        id: &str,
        entry: StatuteEntry,
        message: &str,
    ) -> ServiceResult<Uuid> {
        self.commit(branch, id, entry, message, "author")
            .map_err(crate::ServiceError::invalid)
    }
}

fn manager() -> VersionControlManager {
    VersionControlManager::new().with_clock(Arc::new(FixedClock::new(at(1_700_000_000))))
}

// --- Commit hash ----------------------------------------------------------

#[test]
fn the_0_1_6_hash_is_recognised() -> ServiceResult<()> {
    let mut commit =
        Commit::try_new_at("main", "S1", entry("T", "E"), "m", "a", at(1_704_164_645))?;
    assert!(!commit.verify_legacy_v016_hash());
    // sha256("main" "S1" "m" "a" "2024-01-02T03:04:05+00:00"), by python3.
    commit.commit_hash =
        "d3825fdb0ef9491c532027a0f9a197d8f63da56e08920e1eccb88c07f0710326".to_string();
    assert!(commit.verify_legacy_v016_hash());
    assert!(!commit.verify_hash(&[]));
    Ok(())
}

#[test]
fn the_commit_hash_follows_its_documented_layout() -> ServiceResult<()> {
    let parent = Commit::try_new_at("main", "S1", entry("T", "E"), "p", "a", at(10))?;
    let mut child = Commit::try_new_at("main", "S1", entry("T2", "E"), "c", "a", at(20))?;
    child.parent_commits.push(parent.commit_id);
    child.rehash(&[&parent.commit_hash])?;
    // F(x) = u64be(len x) || x; transcript = F(tag) F(domain) (F(label) F(value))*.
    let frame = |out: &mut Vec<u8>, bytes: &[u8]| {
        out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
        out.extend_from_slice(bytes);
    };
    let mut bytes = Vec::new();
    frame(&mut bytes, b"legalis-crypto/transcript/v1");
    frame(&mut bytes, b"legalis/registry/commit-hash/v1");
    frame(&mut bytes, b"content");
    frame(&mut bytes, &commit_crypto::content_digest(&child)?);
    frame(&mut bytes, b"parents");
    frame(&mut bytes, &1u64.to_be_bytes());
    frame(&mut bytes, b"parent-hash");
    frame(&mut bytes, parent.commit_hash.as_bytes());
    let expected = format!("sha256:{}", legalis_crypto::hash::sha256(&bytes).to_hex());
    assert_eq!(child.commit_hash, expected);
    assert_eq!(child.short_hash().len(), 8);
    assert!(expected[7..].starts_with(&child.short_hash()));
    Ok(())
}

#[test]
fn every_part_of_the_commit_changes_the_hash() -> ServiceResult<()> {
    let base = Commit::try_new_at("main", "S1", entry("T", "E"), "m", "a", at(5))?;
    let mut variants = Vec::new();
    let mut c = base.clone();
    c.statute_entry.statute.effect.description = "E2".into();
    variants.push(c);
    let mut c = base.clone();
    c.statute_entry.tags.push("t".into());
    variants.push(c);
    let mut c = base.clone();
    c.statute_entry.statute.preconditions.push(Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value: 18,
    });
    variants.push(c);
    let mut c = base.clone();
    c.message = "other".into();
    variants.push(c);
    let mut c = base.clone();
    c.timestamp = at(6);
    variants.push(c);
    for variant in &variants {
        assert!(!variant.verify_hash(&[]), "{variant:?}");
    }
    assert!(base.verify_hash(&[]));
    let with_parent = base.clone().with_parent(Uuid::nil());
    assert_ne!(with_parent.commit_hash, base.commit_hash);
    assert!(!with_parent.verify_hash(&["sha256:00"]));
    Ok(())
}

#[test]
fn rewriting_an_ancestor_breaks_its_descendants() -> ServiceResult<()> {
    let mut vc = manager();
    let first = vc.c("main", "S1", entry("T", "E"), "1")?;
    let second = vc.c("main", "S1", entry("T", "E2"), "2")?;
    vc.verify_commit(second)?;
    assert_eq!(vc.verify_branch("main")?, 2);
    // Rewrite the first commit and re-hash it consistently: its own hash is
    // valid again, but the child still binds the old one.
    if let Some(c) = vc.commits.get_mut(&first) {
        c.statute_entry.statute.title = "Rewritten".into();
        c.rehash(&[])?;
    }
    vc.verify_commit(first)?;
    assert!(vc.verify_commit(second).is_err());
    assert!(vc.verify_branch("main").is_err());
    Ok(())
}

// --- Signatures -----------------------------------------------------------

#[test]
fn signatures_verify_only_for_the_signed_content_and_key() -> ServiceResult<()> {
    let mut vc = manager();
    let id = vc.c("main", "S1", entry("T", "E"), "m")?;
    let alice = SigningKey::generate(SignatureAlgorithm::default())?;
    let mallory = SigningKey::generate(SignatureAlgorithm::default())?;
    vc.sign_commit_with(id, &alice)?;
    let key_id = vc.verify_commit_signature(id, alice.public_key())?;
    assert_eq!(key_id, alice.key_id());
    assert!(
        vc.verify_commit_signature(id, mallory.public_key())
            .is_err()
    );

    let commit = vc
        .get_commit(id)
        .cloned()
        .ok_or_else(|| crate::ServiceError::invalid("x"))?;
    let alice_text = encode_commit_public_key(alice.public_key());
    assert!(commit.verify_signature(&alice_text));
    assert_eq!(
        decode_commit_public_key(&alice_text)?.key_id(),
        alice.key_id()
    );

    // An edited snapshot with the old hash and signature is refused.
    let mut edited = commit.clone();
    edited.statute_entry.statute.effect.description = "changed".into();
    assert!(!edited.verify_signature(&alice_text));
    let mut edited = commit.clone();
    edited.author = "mallory".into();
    assert!(!edited.verify_signature(&alice_text));
    let mut edited = commit.clone();
    edited.commit_hash = "sha256:00".into();
    assert!(!edited.verify_signature(&alice_text));

    // Signing again with another key and pasting the old signature fails.
    let mut stolen = commit.clone();
    stolen.sign_with(&mallory)?;
    assert!(!stolen.verify_signature(&alice_text));

    // Trust stores verify too.
    let mut trust = TrustStore::new();
    trust.insert(alice.public_key().clone(), Validity::unbounded())?;
    assert!(
        commit
            .verify_signature_with(&trust.at(std::time::UNIX_EPOCH))
            .is_ok()
    );
    Ok(())
}

#[test]
fn forged_and_malformed_signatures_are_refused() -> ServiceResult<()> {
    let mut vc = manager();
    let id = vc.c("main", "S1", entry("T", "E"), "m")?;
    #[allow(deprecated)]
    {
        assert!(vc.sign_commit(id, "SIG:alice:abcdef").is_err());
        assert!(vc.sign_commit(id, "lgcs1:not-base64!").is_err());
        assert!(vc.sign_commit(id, "lgcs1:AAAA").is_err());
    }
    let commit = vc
        .get_commit(id)
        .cloned()
        .ok_or_else(|| crate::ServiceError::invalid("x"))?;
    assert!(commit.signature.is_none());
    assert!(!commit.verify_signature("alice"));
    let forged = commit.with_signature("SIG:alice:abcdef");
    assert!(!forged.verify_signature("alice"));
    assert!(!forged.verify_signature("SIG:alice"));
    Ok(())
}

// --- Merge ----------------------------------------------------------------

#[test]
fn three_way_merge_rules() -> ServiceResult<()> {
    let base = entry("T", "E")
        .with_tag("a")
        .with_tag("b")
        .with_metadata("k1", "v1")
        .with_metadata("k2", "v2");
    let mut source = base.clone();
    source.tags.retain(|t| t != "a");
    source.tags.push("s".into());
    source.metadata.insert("k1".into(), "source".into());
    source.metadata.remove("k2");
    source.statute.title = "Source title".into();
    let mut target = base.clone();
    target.tags.push("t".into());
    target.metadata.insert("k3".into(), "target".into());
    target.status = StatuteStatus::Active;

    let merged = merge_entries(Some(&base), &source, &target, at(99))?
        .map_err(|c| crate::ServiceError::invalid(format!("{c:?}")))?;
    assert_eq!(merged.statute.title, "Source title");
    assert_eq!(merged.status, StatuteStatus::Active);
    assert_eq!(merged.tags, vec!["b", "t", "s"]);
    assert_eq!(
        merged.metadata.get("k1").map(String::as_str),
        Some("source")
    );
    assert_eq!(merged.metadata.get("k2"), None);
    assert_eq!(
        merged.metadata.get("k3").map(String::as_str),
        Some("target")
    );
    assert_eq!(merged.version, 2);
    assert_eq!(merged.modified_at, at(99));

    // Divergent edits of the same value conflict and carry the base.
    let mut source2 = base.clone();
    source2.metadata.insert("k1".into(), "x".into());
    source2.statute.effect.description = "Es".into();
    let mut target2 = base.clone();
    target2.metadata.insert("k1".into(), "y".into());
    target2.statute.effect.description = "Et".into();
    let conflicts = match merge_entries(Some(&base), &source2, &target2, at(99))? {
        Ok(_) => Vec::new(),
        Err(c) => c,
    };
    let names: Vec<&str> = conflicts.iter().map(|c| c.field_name.as_str()).collect();
    assert_eq!(names, vec!["effect", "metadata.k1"]);
    assert!(
        conflicts[0]
            .base_value
            .as_deref()
            .is_some_and(|b| b.contains("\"E\""))
    );
    assert_eq!(conflicts[1].base_value.as_deref(), Some("\"v1\""));

    // Without a base, any difference of a single value conflicts.
    let unrelated = match merge_entries(None, &source, &target, at(99))? {
        Ok(_) => Vec::new(),
        Err(c) => c,
    };
    assert!(unrelated.iter().all(|c| c.base_value.is_none()));
    assert!(unrelated.iter().any(|c| c.field_name == "title"));
    Ok(())
}

#[test]
fn merge_of_one_side_returns_that_side_unchanged() -> ServiceResult<()> {
    let base = entry("T", "E");
    let mut source = base.clone();
    source.statute.title = "New".into();
    source.version = 2;
    let merged = merge_entries(Some(&base), &source, &base, at(1))?
        .map_err(|c| crate::ServiceError::invalid(format!("{c:?}")))?;
    assert_eq!(merged.version, 2);
    assert_eq!(merged.etag, source.etag);
    Ok(())
}

#[test]
fn branches_merge_per_statute_with_history() -> ServiceResult<()> {
    let mut vc = manager();
    vc.c("main", "S1", entry("T", "E"), "s1")?;
    let mut s2 = entry("Other", "E");
    s2.statute.id = "S2".into();
    vc.c("main", "S2", s2.clone(), "s2")?;
    vc.create_branch("feature", Some("main".into()), "b")
        .map_err(crate::ServiceError::invalid)?;
    // The new branch starts at main's head.
    assert_eq!(
        vc.get_branch("feature").and_then(|b| b.head_commit),
        vc.get_branch("main").and_then(|b| b.head_commit)
    );
    let mut s1_feature = entry("T", "E");
    s1_feature.statute.title = "Feature".into();
    vc.c("feature", "S1", s1_feature, "f1")?;
    let mut s2_feature = s2.clone();
    s2_feature.tags.push("feature".into());
    vc.c("feature", "S2", s2_feature, "f2")?;
    let mut s1_main = entry("T", "E");
    s1_main.statute.effect.description = "Main".into();
    vc.c("main", "S1", s1_main, "m1")?;

    let result = vc.merge_branch("feature", "main", "c");
    assert!(result.success, "{:?}", result.conflicts);
    let head = vc
        .get_branch("main")
        .and_then(|b| b.head_commit)
        .ok_or_else(|| crate::ServiceError::invalid("no head"))?;
    assert_eq!(Some(head), result.merge_commit_id);
    let history = vc.get_commit_history("main");
    let ids: HashSet<Uuid> = history.iter().map(|c| c.commit_id).collect();
    assert_eq!(ids.len(), history.len(), "history lists each commit once");
    let latest = |id: &str| {
        history
            .iter()
            .rev()
            .find(|c| c.statute_id == id)
            .map(|c| c.statute_entry.clone())
    };
    let s1 = latest("S1").ok_or_else(|| crate::ServiceError::invalid("S1"))?;
    assert_eq!(s1.statute.title, "Feature");
    assert_eq!(s1.statute.effect.description, "Main");
    let s2 = latest("S2").ok_or_else(|| crate::ServiceError::invalid("S2"))?;
    assert_eq!(s2.tags, vec!["feature"]);
    let merge_commit = vc
        .get_commit(head)
        .ok_or_else(|| crate::ServiceError::invalid("merge commit"))?;
    assert_eq!(merge_commit.statute_id, "S2");
    let first_merge = vc
        .get_commit(merge_commit.parent_commits[0])
        .ok_or_else(|| crate::ServiceError::invalid("first merge commit"))?;
    assert_eq!(first_merge.statute_id, "S1");
    assert_eq!(first_merge.parent_commits.len(), 2);
    assert_eq!(vc.verify_branch("main")?, history.len());

    // Merging again changes nothing.
    let again = vc.merge_branch("feature", "main", "c");
    assert!(again.success);
    assert_eq!(again.merge_commit_id, None);
    assert_eq!(again.message, "Already up to date");
    Ok(())
}

#[test]
fn conflicts_of_several_statutes_are_named_by_statute() -> ServiceResult<()> {
    let mut vc = manager();
    let mut s2 = entry("T", "E");
    s2.statute.id = "S2".into();
    vc.c("main", "S1", entry("T", "E"), "1")?;
    vc.c("main", "S2", s2.clone(), "2")?;
    vc.create_branch("feature", Some("main".into()), "b")
        .map_err(crate::ServiceError::invalid)?;
    vc.c("feature", "S1", entry("F", "E"), "f")?;
    let mut s2f = s2.clone();
    s2f.statute.title = "F2".into();
    vc.c("feature", "S2", s2f, "f")?;
    vc.c("main", "S1", entry("M", "E"), "m")?;
    let head_before = vc.get_branch("main").and_then(|b| b.head_commit);
    let result = vc.merge_branch("feature", "main", "c");
    assert!(!result.success);
    let names: Vec<&str> = result
        .conflicts
        .iter()
        .map(|c| c.field_name.as_str())
        .collect();
    assert_eq!(names, vec!["S1/title"]);
    assert_eq!(
        vc.get_branch("main").and_then(|b| b.head_commit),
        head_before
    );
    Ok(())
}

#[test]
fn history_of_a_diamond_lists_each_commit_once_parents_first() -> ServiceResult<()> {
    let mut vc = manager();
    vc.c("main", "S1", entry("T", "E"), "1")?;
    vc.create_branch("x", Some("main".into()), "a")
        .map_err(crate::ServiceError::invalid)?;
    vc.c("x", "S1", entry("T", "X"), "x")?;
    vc.c("main", "S1", entry("M", "E"), "m")?;
    assert!(vc.merge_branch("x", "main", "a").success);
    let history = vc.get_commit_history("main");
    assert_eq!(history.len(), 4);
    let position: HashMap<Uuid, usize> = history
        .iter()
        .enumerate()
        .map(|(i, c)| (c.commit_id, i))
        .collect();
    for (i, commit) in history.iter().enumerate() {
        for parent in &commit.parent_commits {
            assert!(position[parent] < i);
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    // Applying a change on one side only always yields that change, and a
    // merge is symmetric when nothing conflicts.
    #[test]
    fn one_sided_changes_always_merge(
        title in "[a-z]{1,8}",
        tags in proptest::collection::vec("[a-z]{1,4}", 0..5),
        key in "[a-z]{1,4}",
        value in "[a-z]{0,4}",
    ) {
        let base = entry("T", "E");
        let mut source = base.clone();
        source.statute.title = title.clone();
        let mut target = base.clone();
        target.tags = tags.clone();
        target.metadata.insert(key.clone(), value.clone());
        let ab = merge_entries(Some(&base), &source, &target, at(3));
        let ba = merge_entries(Some(&base), &target, &source, at(3));
        let (Ok(Ok(ab)), Ok(Ok(ba))) = (ab, ba) else {
            return Err(TestCaseError::fail("one-sided changes conflicted"));
        };
        prop_assert_eq!(&ab.statute.title, &title);
        prop_assert_eq!(&ba.statute.title, &title);
        let mut expected_tags = Vec::new();
        for t in &tags {
            if !expected_tags.contains(t) {
                expected_tags.push(t.clone());
            }
        }
        prop_assert_eq!(&ab.tags, &expected_tags);
        prop_assert_eq!(ab.metadata.get(&key), Some(&value));
        prop_assert_eq!(ba.metadata.get(&key), Some(&value));
    }
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<VersionControlManager>();
    check::<Commit>();
}

use super::objects::*;
use super::*;
use crate::service_error::ServiceError;
use legalis_core::clock::FixedClock;
use legalis_core::{ComparisonOp, Condition, Effect, EffectType, StatuteException};
use proptest::prelude::*;

fn at(seconds: i64) -> FixedClock {
    FixedClock::new(DateTime::from_timestamp(1_700_000_000 + seconds, 0).unwrap())
}

fn law(id: &str, title: &str) -> Statute {
    Statute::new(id, title, Effect::new(EffectType::Grant, "Benefit"))
}

fn assert_same(a: &Statute, b: &Statute) {
    assert_eq!(
        serde_json::to_value(a).unwrap(),
        serde_json::to_value(b).unwrap()
    );
}

fn age(value: u32) -> Condition {
    Condition::Age {
        operator: ComparisonOp::GreaterOrEqual,
        value,
    }
}

fn memory() -> StatuteGitRepository {
    StatuteGitRepository::new_at(std::env::temp_dir().join("legalis-in-memory"), &at(0))
}

fn commit(repo: &mut StatuteGitRepository, branch: &str, statute: Statute, second: i64) -> String {
    repo.checkout(branch).unwrap();
    repo.try_commit_at(
        statute,
        &format!("change {second}"),
        &format!("author{second}"),
        &at(second),
    )
    .unwrap()
}

/// `main` with the law, and a branch `feature` at the same commit.
fn forked(statute: Statute) -> StatuteGitRepository {
    let mut repo = memory();
    commit(&mut repo, "main", statute, 1);
    repo.create_branch_at("feature", None, &at(1)).unwrap();
    repo
}

fn merge(
    repo: &mut StatuteGitRepository,
    source: &str,
    target: &str,
    options: &MergeOptions,
    second: i64,
) -> ServiceResult<BranchMerge> {
    repo.merge_branches_at(source, target, options, &at(second))
}

fn auto() -> MergeOptions {
    MergeOptions::new("carol")
}

fn title<'a>(repo: &'a StatuteGitRepository, branch: &str, id: &str) -> &'a str {
    &repo.statute_on(branch, id).unwrap().statute.title
}

/// Commits a root tree made of any files, as other tools would.
fn foreign_commit(
    repo: &mut StatuteGitRepository,
    branch: &str,
    files: &[(&str, &[u8])],
    second: i64,
) -> String {
    let mut pending = Pending::default();
    let mut root = Vec::new();
    let mut directories: BTreeMap<&str, Vec<TreeEntry>> = BTreeMap::new();
    let entry = |mode: &str, name: &str, id| TreeEntry {
        mode: mode.to_string(),
        name: name.as_bytes().to_vec(),
        id,
    };
    for (path, content) in files {
        let id = pending.add(Kind::Blob, content.to_vec());
        match path.split_once('/') {
            Some((directory, name)) => directories
                .entry(directory)
                .or_default()
                .push(entry(MODE_FILE, name, id)),
            None => root.push(entry(MODE_FILE, path, id)),
        }
    }
    for (name, entries) in directories {
        let id = pending.add(Kind::Tree, encode_tree(&entries).unwrap());
        root.push(entry(MODE_TREE, name, id));
    }
    let tree = pending.add(Kind::Tree, encode_tree(&root).unwrap());
    let parents = repo.branch(branch).unwrap().head().map(str::to_string);
    repo.record(
        pending,
        std::collections::HashMap::new(),
        NewCommit {
            branch,
            parents: parents.into_iter().collect(),
            tree,
            message: "by another tool",
            author: Person::parse("tool").unwrap(),
            time: at(second).now(),
        },
    )
    .unwrap()
}

fn files_of(repo: &StatuteGitRepository, branch: &str) -> BTreeMap<String, String> {
    fn walk(reader: &store::Reader<'_>, id: &str, path: &str, out: &mut BTreeMap<String, String>) {
        for entry in reader.read_tree(id).unwrap() {
            let name = format!("{path}{}", String::from_utf8(entry.name.clone()).unwrap());
            if entry.is_tree() {
                walk(reader, &entry.id, &format!("{name}/"), out);
            } else {
                let content = reader.read(&entry.id, Kind::Blob).unwrap();
                out.insert(name, String::from_utf8(content.to_vec()).unwrap());
            }
        }
    }
    let head = repo.head_of(branch).unwrap().unwrap();
    let mut out = BTreeMap::new();
    let tree = &repo.history.at(head).tree;
    walk(&repo.store.reader().unwrap(), tree, "", &mut out);
    out
}

// ---- Objects ------------------------------------------------------------

/// The expected ids are those of `git hash-object` and `git mktree`.
#[test]
fn ids_are_those_of_git() {
    assert_eq!(
        object_id(Kind::Blob, b""),
        "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391"
    );
    assert_eq!(
        object_id(Kind::Blob, b"hello world\n"),
        "3b18e512dba79e4c8300dd08aeb37f8e728b8dad"
    );
    assert_eq!(
        object_id(Kind::Tree, b""),
        "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
    );
}

/// `foo.txt`, `foo` as a directory, `foo0`: Git compares the directory as
/// `foo/`, which is after `foo.txt` and before `foo0`.
#[test]
fn directories_sort_as_if_they_ended_with_a_slash() {
    let id = object_id(Kind::Blob, b"");
    let entry = |mode: &str, name: &str| TreeEntry {
        mode: mode.to_string(),
        name: name.as_bytes().to_vec(),
        id: id.clone(),
    };
    let entries = [
        entry(MODE_FILE, "foo0"),
        entry(MODE_TREE, "foo"),
        entry(MODE_FILE, "foo.txt"),
    ];
    let read = parse_tree(&encode_tree(&entries).unwrap()).unwrap();
    let names: Vec<_> = read.iter().map(|entry| entry.name.as_slice()).collect();
    assert_eq!(names, [&b"foo.txt"[..], b"foo", b"foo0"]);
}

/// The ids were checked with Git itself: `git fsck --strict` on the same
/// repository on disk, and `git cat-file | git hash-object` for each object.
#[test]
fn a_history_has_the_ids_that_git_computes() {
    let mut repo = memory();
    for id in ["a", "b"] {
        repo.try_commit_at(law(id, "x"), "m", "alice", &at(0))
            .unwrap();
    }
    repo.try_commit_at(
        law("law/1", "One"),
        "Enact\n\nbody",
        "Alice <alice@example.org>",
        &at(1),
    )
    .unwrap();
    repo.create_branch_at("feature/x", None, &at(2)).unwrap();
    repo.checkout("feature/x").unwrap();
    let second = repo
        .try_commit_at(law("law/1", "Two"), "Rename", "bob", &at(3))
        .unwrap();
    assert_eq!(second, "8362723f74e800812aca6a3461a50f34c9bf497c");
    let merged = merge(&mut repo, "feature/x", "main", &auto(), 4).unwrap();
    assert_eq!(
        merged.commit(),
        Some("27f07863ecde95118e08ed2106a7299a847082d5")
    );
}

#[test]
fn a_commit_of_git_with_a_signature_is_read() {
    let text = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\
                author A U Thor <a@example.org> 1700000000 +0900\n\
                committer C O Mitter <c@example.org> 1700000060 +0000\n\
                gpgsig -----BEGIN PGP SIGNATURE-----\n \n author Mallory <m@x> 1 +0000\n \
                -----END PGP SIGNATURE-----\n\nSubject\n\nauthor of the text\n";
    let commit = parse_commit(text.as_bytes()).unwrap();
    assert_eq!(commit.author.display(), "A U Thor <a@example.org>");
    assert_eq!(commit.time, at(60).now());
    assert_eq!(commit.message, "Subject\n\nauthor of the text");
    assert!(commit.parents.is_empty());
}

#[test]
fn damaged_commits_are_refused() {
    for text in [
        "",
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n\nno author\n",
        "tree zz\nauthor a <> 1 +0000\ncommitter a <> 1 +0000\n\nm\n",
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nparent 12\nauthor a <> 1 +0000\ncommitter a <> 1 +0000\n\nm\n",
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor a <> x +0000\ncommitter a <> 1 +0000\n\nm\n",
    ] {
        assert!(
            matches!(
                parse_commit(text.as_bytes()),
                Err(ServiceError::Integrity(_))
            ),
            "{text:?}"
        );
    }
}

/// Decided with `git check-ref-format --branch`.
#[test]
fn branch_names_follow_the_rules_of_git() {
    for good in ["main", "feature/x", "a.b", "日本", "x@y", "a-", "@"] {
        assert!(check_branch_name(good).is_ok(), "{good}");
    }
    for bad in [
        "", "a b", "a..b", "-a", "a/", "/a", "a//b", ".a", "a/.b", "a.lock", "a.lock/b", "a.",
        "a~1", "a^", "a:b", "a?", "a*", "a[", "a\\b", "a@{b", "a\u{7f}", "HEAD",
    ] {
        assert!(check_branch_name(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn authors() {
    let person = Person::parse(" Alice B. <alice@example.org> ").unwrap();
    assert_eq!(
        (person.name.as_str(), person.email.as_str()),
        ("Alice B.", "alice@example.org")
    );
    assert_eq!(Person::parse("alice").unwrap().display(), "alice");
    for bad in [
        "", "  ", "<a@b>", "a <b", "a <b> c", "a\nb", "a <b\0>", "a <<b>",
    ] {
        assert!(Person::parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn file_names() {
    assert_eq!(file_name("law-1_a.b"), "law-1_a.b.statute.json");
    assert_eq!(file_name("../x"), "%2E.%2Fx.statute.json");
    assert_eq!(file_name("a%b"), "a%25b.statute.json");
    // Not what `file_name` writes for any id.
    for other in [
        "a%2f.statute.json",
        "a%61.statute.json",
        ".statute.json",
        "x.json",
        "a%2",
    ] {
        assert_eq!(statute_id_of(other.as_bytes()), None, "{other}");
    }
}

proptest! {
    #[test]
    fn a_file_name_gives_the_id_back(id in "\\PC{1,20}") {
        let name = file_name(&id);
        prop_assert!(!name.contains('/') && !name.starts_with('.'));
        prop_assert_eq!(statute_id_of(name.as_bytes()), Some(id));
    }

    #[test]
    fn parsers_survive_damage(at in 0usize..400, byte: u8, cut in 0usize..400) {
        let commit = encode_commit(&Commit {
            tree: object_id(Kind::Tree, b""),
            parents: vec![object_id(Kind::Blob, b"")],
            author: Person::parse("A <a@b>").unwrap(),
            time: DateTime::from_timestamp(1, 0).unwrap(),
            message: "text".to_string(),
        }).unwrap();
        let tree = encode_tree(&[TreeEntry {
            mode: MODE_FILE.to_string(),
            name: b"name".to_vec(),
            id: object_id(Kind::Blob, b""),
        }]).unwrap();
        let (statute, _) = encode_statute(&law("a", "b")).unwrap();
        for mut content in [commit, tree, statute] {
            let index = at % content.len();
            content[index] = byte;
            content.truncate(content.len().saturating_sub(cut % 50));
            let _ = parse_commit(&content);
            let _ = parse_statute(&content, "a");
            if let Ok(entries) = parse_tree(&content) {
                let again = parse_tree(&encode_tree(&entries).unwrap()).unwrap();
                prop_assert_eq!(again.len(), entries.len());
            }
        }
    }
}

// ---- Commits, branches, log ----------------------------------------------

#[test]
fn a_new_repository_has_an_empty_main_branch() {
    let mut repo = memory();
    assert_eq!(repo.current_branch(), "main");
    assert_eq!(repo.list_branches().len(), 1);
    assert_eq!(repo.list_branches()[0].head, "");
    assert!(!repo.is_on_disk());
    repo.create_branch("feature", None).unwrap();
    assert_eq!(repo.list_branches().len(), 2);
    repo.checkout("feature").unwrap();
    assert_eq!(repo.current_branch(), "feature");
    assert!(repo.log("law").is_empty());
}

#[test]
fn exceptions_and_every_other_part_are_kept() {
    let mut statute = law("law", "Title").with_precondition(age(18));
    statute.effect = Effect::new(EffectType::Grant, "x")
        .with_parameter("b", "2")
        .with_parameter("a", "1");
    statute.discretion_logic = Some("hardship".to_string());
    statute.exceptions = vec![StatuteException::new("e1", "The old are exempt", age(65))];
    let mut repo = memory();
    commit(&mut repo, "main", statute.clone(), 1);
    assert_same(&repo.statute_on("main", "law").unwrap().statute, &statute);
    let text = &files_of(&repo, "main")["statutes/law.statute.json"];
    assert!(text.find("\"a\": \"1\"").unwrap() < text.find("\"b\": \"2\"").unwrap());
    assert!(text.contains("The old are exempt"));
}

#[test]
fn what_cannot_be_committed_changes_nothing() {
    let mut repo = memory();
    commit(&mut repo, "main", law("law", "One"), 1);
    let head = repo.list_branches()[0].head.clone();
    let mut deep = age(18);
    for _ in 0..200 {
        deep = Condition::Not(Box::new(deep));
    }
    let attempts = [
        (law("law", "x").with_precondition(deep), "m", "a"),
        (law("", "x"), "m", "a"),
        (law("law", "x"), "m\0", "a"),
        (law("law", "x"), "m", "a\nb"),
    ];
    for (statute, message, author) in attempts {
        let result = repo.try_commit_at(statute, message, author, &at(2));
        assert!(
            matches!(result, Err(ServiceError::InvalidInput(_))),
            "{result:?}"
        );
    }
    assert!(
        repo.try_commit_at(law("law", "x"), "m", "a", &at(-1_700_000_001))
            .is_err()
    );
    repo.current_branch = "missing".to_string();
    assert!(repo.try_commit(law("law", "x"), "m", "a").is_err());
    #[allow(deprecated)]
    let id = repo.commit(law("law", "x"), "m", "a");
    assert_eq!(id, "");
    assert_eq!(repo.list_branches().len(), 1);
    assert_eq!(repo.list_branches()[0].head, head);
}

#[test]
fn branches_that_cannot_be_made() {
    let mut repo = memory();
    assert!(repo.create_branch("main", None).is_err());
    assert!(repo.create_branch("x", Some("missing")).is_err());
    assert!(repo.create_branch("a b", None).is_err());
    assert!(repo.checkout("missing").is_err());
    assert_eq!(repo.list_branches().len(), 1);
}

#[test]
fn the_log_is_that_of_the_branch() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    commit(&mut repo, "feature", law("other", "Other"), 3);
    let titles = |repo: &StatuteGitRepository, branch: &str| -> Vec<String> {
        let log = repo.log_on(branch, "law").unwrap();
        log.iter().map(|v| v.statute.title.clone()).collect()
    };
    assert_eq!(titles(&repo, "main"), ["One", "Main"]);
    assert_eq!(titles(&repo, "feature"), ["One"]);
    assert_eq!(repo.statute_ids("main").unwrap(), ["law"]);
    assert_eq!(repo.statute_ids("feature").unwrap(), ["law", "other"]);
    // A commit without a change to the statute is not in its log.
    commit(&mut repo, "main", law("law", "Main"), 4);
    assert_eq!(titles(&repo, "main"), ["One", "Main"]);
    assert!(repo.log_on("missing", "law").is_err());
}

#[test]
fn branches_are_compared_at_their_heads() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "feature", law("law", "Two"), 2);
    commit(&mut repo, "feature", law("other", "Other"), 3);
    let comparison = repo.compare_branches("law", "main", "feature").unwrap();
    assert_eq!(comparison.diff.changes.len(), 1);
    assert_eq!(comparison.diff.changes[0].old_value.as_deref(), Some("One"));
    assert_eq!(comparison.diff.changes[0].new_value.as_deref(), Some("Two"));
    assert!(repo.compare_branches("other", "main", "feature").is_err());
    assert!(repo.compare_branches("law", "main", "missing").is_err());
}

// ---- Merging branches ------------------------------------------------------

#[test]
fn changes_of_different_parts_are_combined() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    commit(&mut repo, "main", law("only-main", "x"), 3);
    commit(
        &mut repo,
        "feature",
        law("law", "One").with_precondition(age(18)),
        4,
    );
    commit(&mut repo, "feature", law("only-feature", "x"), 5);
    let result = merge(&mut repo, "feature", "main", &auto(), 6).unwrap();
    let BranchMerge::Merged {
        commit,
        statutes,
        resolved,
    } = result
    else {
        panic!("not merged");
    };
    assert!(resolved.is_empty());
    assert_eq!(statutes, ["law", "only-feature"]);
    let merged = &repo.statute_on("main", "law").unwrap().statute;
    assert_same(merged, &law("law", "Main").with_precondition(age(18)));
    assert_eq!(
        repo.statute_ids("main").unwrap(),
        ["law", "only-feature", "only-main"]
    );
    assert_eq!(repo.branch("main").unwrap().head, commit);
    // Both parents, the target first; the source branch stays.
    let node = repo.history.at(repo.history.position(&commit).unwrap());
    let heads: Vec<_> = node
        .parents
        .iter()
        .map(|&p| repo.history.at(p).time)
        .collect();
    assert_eq!(heads, [at(3).now(), at(5).now()]);
    assert_eq!(title(&repo, "feature", "law"), "One");
}

#[test]
fn a_conflict_changes_nothing_until_it_is_resolved() {
    let mut repo = forked(law("law", "One"));
    let head = commit(&mut repo, "main", law("law", "Main"), 2);
    commit(&mut repo, "feature", law("law", "Feature"), 3);
    let mut request = PullRequest::new("7", "Rename", "", "feature", "main", "bob");

    let result = request.merge_into_at(&mut repo, &auto(), &at(4)).unwrap();
    let BranchMerge::Conflicted { conflicts } = result else {
        panic!("merged");
    };
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].statute_id.as_deref(), Some("law"));
    assert_eq!(conflicts[0].path, "statutes/law.statute.json");
    assert_eq!(request.state, PullRequestState::Open);
    assert_eq!(repo.branch("main").unwrap().head, head);

    let wrong = auto().with_resolution(law("other", "x"));
    assert!(request.merge_into_at(&mut repo, &wrong, &at(4)).is_err());

    let options = auto().with_resolution(law("law", "Agreed"));
    let result = request.merge_into_at(&mut repo, &options, &at(4)).unwrap();
    assert!(result.commit().is_some());
    assert_eq!(request.state, PullRequestState::Merged);
    assert_eq!(title(&repo, "main", "law"), "Agreed");
    let version = repo.statute_on("main", "law").unwrap();
    assert_eq!(version.commit_message, "Merge pull request 7: Rename");
    assert_eq!(version.author, "carol");

    // Merged is merged.
    assert!(request.merge_into_at(&mut repo, &auto(), &at(5)).is_err());
}

#[test]
fn a_side_wins_only_where_both_changed_something() {
    for (strategy, expected) in [
        (MergeStrategy::Ours, "Main"),
        (MergeStrategy::Theirs, "Feature"),
    ] {
        let mut repo = forked(law("law", "One"));
        commit(&mut repo, "main", law("law", "Main"), 2);
        commit(
            &mut repo,
            "feature",
            law("law", "Feature").with_precondition(age(18)),
            3,
        );
        let options = auto().with_strategy(strategy);
        let result = merge(&mut repo, "feature", "main", &options, 4).unwrap();
        let BranchMerge::Merged { resolved, .. } = result else {
            panic!("not merged");
        };
        assert_eq!(resolved.len(), 1);
        let merged = &repo.statute_on("main", "law").unwrap().statute;
        assert_same(merged, &law("law", expected).with_precondition(age(18)));
    }
}

#[test]
fn manual_merges_nothing_that_both_changed() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    commit(
        &mut repo,
        "feature",
        law("law", "One").with_precondition(age(18)),
        3,
    );
    let options = auto().with_strategy(MergeStrategy::Manual);
    let result = merge(&mut repo, "feature", "main", &options, 4).unwrap();
    assert!(result.commit().is_none());
}

#[test]
fn removed_statutes() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("other", "x"), 2);
    foreign_commit(&mut repo, "feature", &[("README", b"no statutes\n")], 3);
    assert!(repo.statute_on("feature", "law").is_err());
    let mut changed = repo.clone();

    let result = merge(&mut repo, "feature", "main", &auto(), 4).unwrap();
    assert!(result.commit().is_some());
    assert_eq!(repo.statute_ids("main").unwrap(), ["other"]);

    // Removed on one side, changed on the other.
    commit(&mut changed, "main", law("law", "Main"), 5);
    let result = merge(&mut changed, "feature", "main", &auto(), 6).unwrap();
    assert!(result.commit().is_none());
    let theirs = auto().with_strategy(MergeStrategy::Theirs);
    let result = merge(&mut changed, "feature", "main", &theirs, 6).unwrap();
    assert!(result.commit().is_some());
    assert_eq!(changed.statute_ids("main").unwrap(), ["other"]);
}

#[test]
fn branches_that_cannot_be_merged() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    // Everything of the source is in the target already; an unknown branch;
    // a branch with itself.
    for source in ["feature", "missing", "main"] {
        assert!(
            merge(&mut repo, source, "main", &auto(), 3).is_err(),
            "{source}"
        );
    }
    repo.add_branch("empty", "", None, at(0).now());
    assert!(merge(&mut repo, "empty", "main", &auto(), 3).is_err());
    commit(&mut repo, "empty", law("law", "Unrelated"), 3);
    let error = merge(&mut repo, "empty", "main", &auto(), 4).unwrap_err();
    assert!(error.to_string().contains("no common ancestor"), "{error}");
}

#[test]
fn other_files_are_kept_and_merged() {
    let one = encode_statute(&law("law", "One")).unwrap().0;
    let file: &str = "statutes/law.statute.json";
    let mut repo = memory();
    foreign_commit(
        &mut repo,
        "main",
        &[
            (file, &one),
            ("README", b"old\n"),
            ("statutes/note.txt", b"n\n"),
        ],
        1,
    );
    repo.create_branch_at("feature", None, &at(1)).unwrap();
    commit(&mut repo, "main", law("law", "Main"), 2);
    let files = files_of(&repo, "main");
    assert_eq!(
        (
            files["README"].as_str(),
            files["statutes/note.txt"].as_str()
        ),
        ("old\n", "n\n")
    );

    foreign_commit(
        &mut repo,
        "feature",
        &[
            (file, &one),
            ("README", b"new\n"),
            ("statutes/note.txt", b"n\n"),
            ("docs/a", b"a\n"),
        ],
        3,
    );
    let mut conflicting = repo.clone();
    assert!(
        merge(&mut repo, "feature", "main", &auto(), 4)
            .unwrap()
            .commit()
            .is_some()
    );
    let files = files_of(&repo, "main");
    assert_eq!(
        (files["README"].as_str(), files["docs/a"].as_str()),
        ("new\n", "a\n")
    );
    assert_eq!(title(&repo, "main", "law"), "Main");

    let main = files_of(&conflicting, "main")[file].clone();
    foreign_commit(
        &mut conflicting,
        "main",
        &[(file, main.as_bytes()), ("README", b"ours\n")],
        5,
    );
    let result = merge(&mut conflicting, "feature", "main", &auto(), 6).unwrap();
    let BranchMerge::Conflicted { conflicts } = result else {
        panic!("merged");
    };
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        (conflicts[0].path.as_str(), &conflicts[0].statute_id),
        ("README", &None)
    );
}

/// Replaces the mode of `statutes/<law>` in the newest commit of a branch.
fn odd_mode(repo: &mut StatuteGitRepository, branch: &str, mode: &str, content: Kind) {
    let mut pending = Pending::default();
    let id = match content {
        Kind::Tree => {
            let blob = pending.add(Kind::Blob, b"x".to_vec());
            let entry = TreeEntry {
                mode: MODE_FILE.to_string(),
                name: b"x".to_vec(),
                id: blob,
            };
            pending.add(Kind::Tree, encode_tree(&[entry]).unwrap())
        }
        _ => pending.add(Kind::Blob, b"elsewhere".to_vec()),
    };
    let mut entry = TreeEntry {
        mode: mode.to_string(),
        name: file_name("law").into_bytes(),
        id,
    };
    for name in [STATUTE_DIR, ""] {
        let tree = pending.add(Kind::Tree, encode_tree(&[entry]).unwrap());
        entry = TreeEntry {
            mode: MODE_TREE.to_string(),
            name: name.as_bytes().to_vec(),
            id: tree,
        };
    }
    let parents = repo.branch(branch).unwrap().head().map(str::to_string);
    let new = NewCommit {
        branch,
        parents: parents.into_iter().collect(),
        tree: entry.id,
        message: "odd",
        author: Person::parse("tool").unwrap(),
        time: at(9).now(),
    };
    repo.record(pending, std::collections::HashMap::new(), new)
        .unwrap();
}

#[test]
fn a_link_or_directory_in_place_of_a_statute_is_not_overwritten() {
    for (mode, kind) in [("120000", Kind::Blob), (MODE_TREE, Kind::Tree)] {
        let mut repo = forked(law("law", "One"));
        odd_mode(&mut repo, "feature", mode, kind);
        let head = repo.branch("feature").unwrap().head.clone();
        assert!(repo.statute_on("feature", "law").is_err());
        repo.checkout("feature").unwrap();
        let refused = repo.try_commit_at(law("law", "Two"), "m", "a", &at(10));
        assert!(refused.unwrap_err().is_unsupported());
        assert_eq!(repo.branch("feature").unwrap().head, head);

        let refused = merge(&mut repo, "feature", "main", &auto(), 10);
        assert!(refused.unwrap_err().is_unsupported());
        assert_eq!(title(&repo, "main", "law"), "One");
    }
}

#[test]
fn a_merge_leaves_the_attributes_as_they_are() {
    let one = encode_statute(&law("law", "One")).unwrap().0;
    let attributes = "/statutes/big.statute.json filter=lfs diff=lfs merge=lfs -text\r\n*.txt text";
    let mut repo = memory();
    let files = [
        ("statutes/law.statute.json", one.as_slice()),
        (".gitattributes", attributes.as_bytes()),
    ];
    foreign_commit(&mut repo, "main", &files, 1);
    repo.create_branch_at("feature", None, &at(1)).unwrap();
    commit(&mut repo, "feature", law("law", "Two"), 2);
    let merged = merge(&mut repo, "feature", "main", &auto(), 3).unwrap();
    assert!(merged.commit().is_some());
    assert_eq!(title(&repo, "main", "law"), "Two");
    assert_eq!(files_of(&repo, "main")[".gitattributes"], attributes);
}

/// Two branches that merged each other have two best common ancestors.
#[test]
fn a_criss_cross_history_is_merged_only_when_the_ancestors_agree() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    commit(
        &mut repo,
        "feature",
        law("law", "One").with_precondition(age(18)),
        3,
    );
    repo.create_branch_at("old-main", Some("main"), &at(3))
        .unwrap();
    let both = [("feature", "main", 4), ("old-main", "feature", 5)];
    for (source, target, second) in both {
        assert!(
            merge(&mut repo, source, target, &auto(), second)
                .unwrap()
                .commit()
                .is_some()
        );
    }
    let heads = ["main", "feature"].map(|b| repo.head_of(b).unwrap().unwrap());
    assert_eq!(repo.history.merge_bases(heads[0], heads[1]).len(), 2);
    commit(&mut repo, "feature", law("new", "New"), 6);

    let mut undone = repo.clone();
    assert!(
        merge(&mut repo, "feature", "main", &auto(), 7)
            .unwrap()
            .commit()
            .is_some()
    );
    assert_eq!(repo.statute_ids("main").unwrap(), ["law", "new"]);

    // `feature` goes back to the title that one of the ancestors has.
    commit(
        &mut undone,
        "feature",
        law("law", "One").with_precondition(age(18)),
        8,
    );
    let result = merge(&mut undone, "feature", "main", &auto(), 9).unwrap();
    assert!(result.commit().is_none());
}

// ---- Blame -----------------------------------------------------------------

fn authors_of(repo: &StatuteGitRepository) -> BTreeMap<String, String> {
    let blame = repo.blame_on("main", "law").unwrap();
    blame
        .entries
        .into_iter()
        .map(|e| (e.target, e.author))
        .collect()
}

#[test]
fn blame_follows_moved_and_changed_parts() {
    let mut repo = memory();
    let mut statute = law("law", "One")
        .with_precondition(age(18))
        .with_precondition(age(20));
    commit(&mut repo, "main", statute.clone(), 1);
    statute.preconditions.insert(0, age(16));
    statute
        .exceptions
        .push(StatuteException::new("e", "old", age(65)));
    commit(&mut repo, "main", statute.clone(), 2);
    statute.preconditions.reverse();
    statute.jurisdiction = Some("JP".to_string());
    commit(&mut repo, "main", statute.clone(), 3);
    statute.preconditions[1] = age(19);
    commit(&mut repo, "main", statute, 4);
    let authors = authors_of(&repo);
    // 20, 19, 16
    assert_eq!(authors["Precondition #1"], "author1");
    assert_eq!(authors["Precondition #2"], "author4");
    assert_eq!(authors["Precondition #3"], "author2");
    assert_eq!(authors["Metadata[exceptions[0]]"], "author2");
    assert_eq!(authors["Metadata[jurisdiction]"], "author3");
    assert_eq!(authors["Title"], "author1");
    assert!(!authors.contains_key("Discretion Logic"));
}

#[test]
fn blame_goes_through_a_merge() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "main", law("law", "Main"), 2);
    commit(
        &mut repo,
        "feature",
        law("law", "One").with_precondition(age(18)),
        3,
    );
    let mut agreed = repo.clone();
    assert!(
        merge(&mut repo, "feature", "main", &auto(), 4)
            .unwrap()
            .commit()
            .is_some()
    );
    let authors = authors_of(&repo);
    assert_eq!(authors["Title"], "author2");
    assert_eq!(authors["Precondition #1"], "author3");
    assert_eq!(authors["Effect"], "author1");

    // What the merge itself brought is by the one who merged.
    commit(&mut agreed, "feature", law("law", "Feature"), 5);
    let options = auto().with_resolution(law("law", "Agreed"));
    assert!(
        merge(&mut agreed, "feature", "main", &options, 6)
            .unwrap()
            .commit()
            .is_some()
    );
    assert_eq!(authors_of(&agreed)["Title"], "carol");
}

#[test]
fn blame_is_about_the_current_branch() {
    let mut repo = forked(law("law", "One"));
    commit(&mut repo, "feature", law("other", "x"), 2);
    assert!(generate_blame(&repo, "other").is_some());
    repo.checkout("main").unwrap();
    assert!(generate_blame(&repo, "other").is_none());
    assert!(repo.blame_on("main", "other").is_err());
}

// ---- merge_statutes, LfsConfig ----------------------------------------------

#[test]
fn two_versions_without_an_ancestor() {
    let (ours, theirs) = (law("law", "One"), law("law", "Two"));
    for (strategy, expected) in [
        (MergeStrategy::Ours, Some("One")),
        (MergeStrategy::Theirs, Some("Two")),
        (MergeStrategy::Auto, None),
        (MergeStrategy::Manual, None),
    ] {
        let result = merge_statutes(&ours, &theirs, strategy);
        assert_eq!(result.success, expected.is_some());
        assert_eq!(result.merged_statute.map(|s| s.title).as_deref(), expected);
        assert_eq!(result.conflicts.len(), 1);
        assert_eq!(result.conflicts[0].target, "Title");
        assert_eq!(
            (
                result.conflicts[0].ours.as_str(),
                result.conflicts[0].theirs.as_str()
            ),
            ("One", "Two")
        );
    }
    let same = merge_statutes(&ours, &ours, MergeStrategy::Auto);
    assert!(same.success && same.conflicts.is_empty());
    assert_same(&same.merged_statute.unwrap(), &ours);
    assert!(!merge_statutes(&ours, &law("x", "One"), MergeStrategy::Auto).success);
}

#[test]
fn the_threshold_counts_the_bytes_of_the_file() {
    let statute = law("law", "日本");
    let bytes = encode_statute(&statute).unwrap().0.len() as u64;
    let config = |enabled, size_threshold| LfsConfig {
        enabled,
        size_threshold,
        ..LfsConfig::default()
    };
    assert!(config(true, bytes - 1).should_use_lfs(&statute));
    assert!(!config(true, bytes).should_use_lfs(&statute));
    assert!(!config(false, 0).should_use_lfs(&statute));
    assert!(config(true, 0).try_should_use_lfs(&law("", "x")).is_err());
}

// ---- On disk ---------------------------------------------------------------

#[cfg(feature = "git")]
mod on_disk {
    use super::*;
    use std::path::Path;

    fn init(directory: &tempfile::TempDir) -> StatuteGitRepository {
        StatuteGitRepository::init(directory.path().join("laws.git")).unwrap()
    }

    #[test]
    fn a_repository_is_read_back_as_it_was() {
        let directory = tempfile::tempdir().unwrap();
        let mut disk = init(&directory);
        let mut memory = memory();
        for repo in [&mut disk, &mut memory] {
            commit(repo, "main", law("law/1", "One"), 1);
            repo.create_branch_at("feature/x", None, &at(2)).unwrap();
            commit(repo, "feature/x", law("law/1", "Two"), 3);
            commit(repo, "main", law("other", "x"), 4);
            let merged = merge(repo, "feature/x", "main", &auto(), 5).unwrap();
            assert!(merged.commit().is_some());
        }
        let again = StatuteGitRepository::open(directory.path().join("laws.git")).unwrap();
        assert!(again.is_on_disk());
        assert_eq!(again.current_branch(), "main");
        for branch in ["main", "feature/x"] {
            let head = &memory.branch(branch).unwrap().head;
            assert_eq!(&disk.branch(branch).unwrap().head, head);
            assert_eq!(&again.branch(branch).unwrap().head, head);
            let versions = |repo: &StatuteGitRepository| {
                let log = repo.log_on(branch, "law/1").unwrap();
                serde_json::to_value(log).unwrap()
            };
            assert_eq!(versions(&again), versions(&memory));
        }
        // From the log of the branch.
        assert_eq!(again.branch("feature/x").unwrap().created_at, at(2).now());
        assert_eq!(again.branch("main").unwrap().created_at, at(1).now());
    }

    #[test]
    fn a_branch_that_moved_is_not_overwritten() {
        let directory = tempfile::tempdir().unwrap();
        let mut first = init(&directory);
        commit(&mut first, "main", law("law", "One"), 1);
        let mut second = StatuteGitRepository::open(first.path.clone()).unwrap();
        let theirs = commit(&mut first, "main", law("law", "Two"), 2);

        let refused = second.try_commit_at(law("law", "Three"), "m", "bob", &at(3));
        assert!(
            matches!(refused, Err(ServiceError::Refused(_))),
            "{refused:?}"
        );
        assert_eq!(title(&second, "main", "law"), "One");
        assert!(second.create_branch("x", None).is_ok());

        second.refresh().unwrap();
        assert_eq!(second.branch("main").unwrap().head, theirs);
        commit(&mut second, "main", law("law", "Three"), 3);
        first.refresh().unwrap();
        assert_eq!(title(&first, "main", "law"), "Three");
        assert_eq!(first.log("law").len(), 3);
        // Two first commits of one branch.
        let mut fresh = StatuteGitRepository::init(directory.path().join("b.git")).unwrap();
        let mut other = StatuteGitRepository::open(fresh.path.clone()).unwrap();
        commit(&mut fresh, "main", law("law", "One"), 1);
        assert!(
            other
                .try_commit_at(law("law", "Two"), "m", "a", &at(2))
                .is_err()
        );
    }

    #[test]
    fn a_checked_out_branch_is_left_alone() {
        let directory = tempfile::tempdir().unwrap();
        gix::ThreadSafeRepository::init_opts(
            directory.path(),
            gix::create::Kind::WithWorktree,
            gix::create::Options::default(),
            gix::open::Options::isolated(),
        )
        .unwrap();
        let mut repo = StatuteGitRepository::open(directory.path()).unwrap();
        assert_eq!(repo.current_branch(), "main");
        let refused = repo.try_commit_at(law("law", "One"), "m", "a", &at(1));
        assert!(
            matches!(refused, Err(ServiceError::Refused(_))),
            "{refused:?}"
        );
        repo.create_branch("drafts", None).unwrap();
        commit(&mut repo, "drafts", law("law", "One"), 1);

        // A linked working tree, as `git worktree add` leaves it.
        let git = directory.path().join(".git");
        let linked = git.join("worktrees").join("w");
        std::fs::create_dir_all(&linked).unwrap();
        std::fs::write(linked.join("HEAD"), "ref: refs/heads/drafts\n").unwrap();
        std::fs::write(linked.join("commondir"), "../..\n").unwrap();
        let place = directory.path().join("elsewhere").join(".git");
        std::fs::write(linked.join("gitdir"), format!("{}\n", place.display())).unwrap();
        let refused = repo.try_commit_at(law("law", "Two"), "m", "a", &at(2));
        assert!(
            matches!(refused, Err(ServiceError::Refused(_))),
            "{refused:?}"
        );
    }

    #[test]
    fn places_without_a_usable_repository() {
        let directory = tempfile::tempdir().unwrap();
        let repo = init(&directory);
        let open = |path: &Path| StatuteGitRepository::open(path);
        assert!(open(&directory.path().join("missing")).is_err());
        assert!(open(directory.path()).is_err());
        // Parent directories are not searched.
        assert!(open(&repo.path.join("objects")).is_err());
        assert!(StatuteGitRepository::init(repo.path.clone()).is_err());
    }

    fn object_path(repo: &StatuteGitRepository, id: &str) -> PathBuf {
        repo.path.join("objects").join(&id[..2]).join(&id[2..])
    }

    #[test]
    fn missing_and_damaged_objects() {
        let directory = tempfile::tempdir().unwrap();
        let mut repo = init(&directory);
        let first = commit(&mut repo, "main", law("law", "One"), 1);
        commit(&mut repo, "main", law("other", "x"), 2);
        let blob = repo.history.state(0, "law").unwrap().blob.clone();
        let kept = std::fs::read(object_path(&repo, &blob)).unwrap();

        // A lost file: the rest can be used.
        std::fs::remove_file(object_path(&repo, &blob)).unwrap();
        let mut damaged = StatuteGitRepository::open(repo.path.clone()).unwrap();
        assert_eq!(damaged.unreadable_statutes().len(), 1);
        assert!(matches!(
            damaged.statute_on("main", "law"),
            Err(ServiceError::Integrity(_))
        ));
        assert_eq!(title(&damaged, "main", "other"), "x");
        commit(&mut damaged, "main", law("other", "y"), 3);

        // Another object under the same id.
        let other = object_path(&repo, &repo.history.state(1, "other").unwrap().blob);
        std::fs::copy(other, object_path(&repo, &blob)).unwrap();
        let swapped = StatuteGitRepository::open(repo.path.clone()).unwrap();
        assert_eq!(swapped.unreadable_statutes().len(), 1);

        std::fs::remove_file(object_path(&repo, &blob)).unwrap();
        std::fs::write(object_path(&repo, &blob), kept).unwrap();
        repo.refresh().unwrap();
        assert!(repo.unreadable_statutes().is_empty());

        // A lost commit: the history is incomplete.
        std::fs::remove_file(object_path(&repo, &first)).unwrap();
        assert!(matches!(repo.refresh(), Err(ServiceError::Integrity(_))));
        assert_eq!(title(&repo, "main", "law"), "One");
    }

    #[test]
    fn files_that_are_no_statutes_are_reported() {
        let directory = tempfile::tempdir().unwrap();
        let mut repo = init(&directory);
        foreign_commit(
            &mut repo,
            "main",
            &[("statutes/law.statute.json", b"{}")],
            1,
        );
        let mut again = StatuteGitRepository::open(repo.path.clone()).unwrap();
        assert_eq!(again.unreadable_statutes().len(), 1);
        // It can be replaced.
        commit(&mut again, "main", law("law", "One"), 2);
        assert_eq!(title(&again, "main", "law"), "One");
    }
}

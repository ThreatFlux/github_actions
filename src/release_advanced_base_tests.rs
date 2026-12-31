//! Tag a merged release whose checks finished after the branch moved on.

use std::{fs, path::PathBuf};

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FEAT_AND_FIX, FIX_THEN_MERGED_RELEASE, ReleaseOptions, ReleaseOutcome, ReleasePhase,
    mock_head_ref, mock_tag_lookup, mock_tag_object, mock_tags, options, publisher,
    write_fixture_repo,
};
use crate::{AdvancedBaseSkip, ReleaseReport};

const TAGS_V022: &str = r#"[{"name":"v0.2.2","commit":{"sha":"tag022sha"}}]"#;
const NOT_FOUND: &str = r#"{"message":"Not Found"}"#;

fn create_pr_options(root: &std::path::Path) -> ReleaseOptions {
    let mut release_options = options(root);
    release_options.create_pr = true;
    release_options
}

/// How `validatedsha`, the checked commit, relates to the branch head.
fn mock_relation(server: &mut ServerGuard, status: &str, hits: usize) -> Mock {
    server
        .mock("GET", "/repos/acme/demo/compare/validatedsha...advancedsha?per_page=1")
        .expect(hits)
        .with_status(200)
        .with_body(format!(r#"{{"status":"{status}"}}"#))
        .create()
}

/// The root manifest, with the same version at `validatedsha` and at the head,
/// which is the next commit on the branch.
fn mock_manifest(server: &mut ServerGuard, version: &str) -> Vec<Mock> {
    let mut mocks = mock_manifest_at(server, "validatedsha", version);
    mocks.extend(mock_later_manifest(server, "advancedsha", version));
    mocks.push(mock_history(server, &[("advancedsha", &["validatedsha"])]));
    mocks
}

/// The commits after `validatedsha` up to the head, each with its parents.
fn mock_history(server: &mut ServerGuard, commits: &[(&str, &[&str])]) -> Mock {
    let listed: Vec<String> = commits
        .iter()
        .map(|(sha, parents)| {
            let parents: Vec<String> =
                parents.iter().map(|sha| format!(r#"{{"sha":"{sha}"}}"#)).collect();
            format!(
                r#"{{"sha":"{sha}","commit":{{"message":"chore: later"}},"parents":[{}]}}"#,
                parents.join(",")
            )
        })
        .collect();
    server
        .mock("GET", "/repos/acme/demo/compare/validatedsha...advancedsha?per_page=100&page=1")
        .with_status(200)
        .with_body(format!(
            r#"{{"total_commits":{},"commits":[{}]}}"#,
            commits.len(),
            listed.join(",")
        ))
        .create()
}

/// The validated commit is read in full.
fn mock_manifest_at(server: &mut ServerGuard, sha: &str, version: &str) -> Vec<Mock> {
    mock_manifest_in(server, sha, "?recursive=1", version)
}

/// Of a later commit only the top folder is read.
fn mock_later_manifest(server: &mut ServerGuard, sha: &str, version: &str) -> Vec<Mock> {
    mock_manifest_in(server, sha, "", version)
}

fn mock_manifest_in(server: &mut ServerGuard, sha: &str, query: &str, version: &str) -> Vec<Mock> {
    vec![
        server
            .mock("GET", format!("/repos/acme/demo/git/trees/{sha}{query}").as_str())
            .with_status(200)
            .with_body(format!(
                r#"{{"tree":[{{"path":"Cargo.toml","type":"blob","mode":"100644","sha":"manifest-{sha}"}}],"truncated":false}}"#
            ))
            .create(),
        server
            .mock("GET", format!("/repos/acme/demo/git/blobs/manifest-{sha}").as_str())
            .match_header("accept", "application/vnd.github.raw+json")
            .with_status(200)
            .with_body(format!("[package]\nname = \"demo\"\nversion = \"{version}\"\n"))
            .create(),
    ]
}

fn mock_range(server: &mut ServerGuard, tags: &str, base_tag: &str, range: &str) -> Vec<Mock> {
    vec![mock_tags(server, tags), mock_compare(server, base_tag, range)]
}

/// The commits between `base_tag` and `validatedsha`.
fn mock_compare(server: &mut ServerGuard, base_tag: &str, range: &str) -> Mock {
    server
        .mock(
            "GET",
            format!("/repos/acme/demo/compare/{base_tag}...validatedsha?per_page=100&page=1")
                .as_str(),
        )
        .with_status(200)
        .with_body(range)
        .create()
}

fn mock_no_writes(server: &mut ServerGuard) -> Vec<Mock> {
    ["POST", "PATCH", "PUT", "DELETE"]
        .map(|method| server.mock(method, Matcher::Any).expect(0).create())
        .into()
}

/// The tag and the release, both on `validatedsha`, and no branch or alias
/// update. The release must not displace a newer one as the latest.
fn mock_tagging(server: &mut ServerGuard) -> Vec<Mock> {
    vec![
        server
            .mock("POST", "/repos/acme/demo/git/tags")
            .match_body(Matcher::Regex(r#""object":"validatedsha""#.into()))
            .with_status(201)
            .with_body(r#"{"sha":"tagobjectsha"}"#)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/refs")
            .match_body(Matcher::Regex(r#""ref":"refs/tags/v0\.2\.3""#.into()))
            .with_status(201)
            .with_body(r#"{"ref":"refs/tags/v0.2.3"}"#)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/releases")
            .match_body(Matcher::Regex(r#""make_latest":"legacy""#.into()))
            .with_status(201)
            .with_body(r#"{"html_url":"https://github.com/acme/demo/releases/tag/v0.2.3"}"#)
            .create(),
        server.mock("PATCH", Matcher::Any).expect(0).create(),
        server.mock("POST", "/repos/acme/demo/git/commits").expect(0).create(),
        server.mock("POST", "/repos/acme/demo/pulls").expect(0).create(),
    ]
}

fn run(server: &ServerGuard, options: &ReleaseOptions) -> anyhow::Result<ReleaseReport> {
    publisher(server).with_advanced_base(true).release_at_head(options, "validatedsha")
}

fn assert_all(mocks: &[Mock]) {
    for mock in mocks {
        mock.assert();
    }
}

#[test]
fn a_merged_version_is_tagged_on_its_validated_commit_after_the_branch_moved() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let head = mock_head_ref(&mut server, "advancedsha", 2);
    let relation = mock_relation(&mut server, "ahead", 2);
    let manifest = mock_manifest(&mut server, "0.2.3");
    let range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let tagging = mock_tagging(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("tagged release");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.commit_sha.as_deref(), Some("validatedsha"));
    assert_all(&range);
    assert_all(&manifest);
    assert_all(&tagging);
    assert_all(&[head, relation, lookup]);
}

/// The release merged at A, a docs commit B followed with the same untagged
/// version, and main reached C before B's checks finished. The run for B tags
/// B, the commit it validated, and not the merge commit A.
#[test]
fn a_later_commit_that_still_holds_the_merged_version_is_tagged_itself() {
    const FIX_THEN_MERGED_RELEASE_THEN_DOCS: &str = r#"{"total_commits":3,"commits":[{"sha":"fixbbbbbbbb","commit":{"message":"fix(testkit): stop log capture racing"},"parents":[{}]},{"sha":"mergeaaaaaa","commit":{"message":"chore: release v0.2.3 (#86)"},"parents":[{}]},{"sha":"validatedsha","commit":{"message":"docs: explain the testkit"},"parents":[{}]}]}"#;
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let head = mock_head_ref(&mut server, "advancedsha", 2);
    let relation = mock_relation(&mut server, "ahead", 2);
    let manifest = mock_manifest(&mut server, "0.2.3");
    let range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE_THEN_DOCS);
    let lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    // The tag object has to name `validatedsha`, which is B here.
    let tagging = mock_tagging(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("tagged release");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.commit_sha.as_deref(), Some("validatedsha"));
    assert_all(&range);
    assert_all(&manifest);
    assert_all(&tagging);
    assert_all(&[head, relation, lookup]);
}

/// The checkout holds another version than the validated commit, so its
/// version must not become a tag there.
#[test]
fn a_checkout_of_another_commit_cannot_choose_the_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _head = mock_head_ref(&mut server, "advancedsha", 1);
    let _relation = mock_relation(&mut server, "ahead", 1);
    let manifest = mock_manifest_at(&mut server, "validatedsha", "0.2.2");
    let no_writes = mock_no_writes(&mut server);

    let error = run(&server, &create_pr_options(temp_dir.path()))
        .expect_err("the manifest must match the validated commit");

    assert!(error.to_string().contains("Cargo.toml"), "{error:#}");
    assert_all(&manifest);
    assert_all(&no_writes);
}

/// The branch is rewritten during the run, so the commit is no longer on it.
#[test]
fn a_branch_that_drops_the_commit_during_the_run_fails_the_request() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _first = mock_head_ref(&mut server, "advancedsha", 1);
    let _second = mock_head_ref(&mut server, "rewrittensha", 1);
    let _relation = mock_relation(&mut server, "ahead", 1);
    let diverged = server
        .mock("GET", "/repos/acme/demo/compare/validatedsha...rewrittensha?per_page=1")
        .with_status(200)
        .with_body(r#"{"status":"diverged"}"#)
        .create();
    let _manifest = mock_manifest(&mut server, "0.2.3");
    let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let error = run(&server, &create_pr_options(temp_dir.path()))
        .expect_err("a guarded release cannot report a successful race skip");

    assert!(error.to_string().contains("requested release was not performed"));
    diverged.assert();
    assert_all(&no_writes);
}

/// The branch moves between the analysis and the tag.
#[test]
fn a_merge_during_the_run_does_not_stop_the_tag() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let first = mock_head_ref(&mut server, "validatedsha", 1);
    let second = mock_head_ref(&mut server, "advancedsha", 1);
    let relation = mock_relation(&mut server, "ahead", 1);
    let _manifest = mock_manifest(&mut server, "0.2.3");
    let range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let tagging = mock_tagging(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("tagged release");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.commit_sha.as_deref(), Some("validatedsha"));
    assert_all(&range);
    assert_all(&tagging);
    assert_all(&[first, second, relation]);
}

/// The release was reverted while its checks ran, before or during the run.
/// Tagging it would publish a withdrawn version and leave the branch behind
/// its own latest tag.
#[test]
fn a_version_the_branch_took_back_is_not_tagged() {
    const WITHDRAWN: ReleaseOutcome =
        ReleaseOutcome::SkippedAdvancedBase(AdvancedBaseSkip::Withdrawn);
    for (first_read, head_version, dry_run, outcome) in [
        ("advancedsha", "0.2.2", false, WITHDRAWN),
        ("validatedsha", "0.2.2", false, WITHDRAWN),
        ("advancedsha", "0.2.4", false, ReleaseOutcome::Released),
        // A dry run names what the real run would do.
        ("advancedsha", "0.2.2", true, WITHDRAWN),
        ("advancedsha", "0.2.4", true, ReleaseOutcome::DryRun),
    ] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _first = mock_head_ref(&mut server, first_read, 1);
        let _last = mock_head_ref(&mut server, "advancedsha", 1);
        let _relation = mock_relation(&mut server, "ahead", 2);
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.dry_run = dry_run;
        let _validated = mock_manifest_at(&mut server, "validatedsha", "0.2.3");
        let mut head = mock_later_manifest(&mut server, "advancedsha", head_version);
        head.push(mock_history(&mut server, &[("advancedsha", &["validatedsha"])]));
        let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
        let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
        let writes = if outcome == ReleaseOutcome::Released {
            mock_tagging(&mut server)
        } else {
            mock_no_writes(&mut server)
        };

        let report = run(&server, &release_options).expect("a decided run");

        assert_eq!(report.outcome, outcome, "{first_read} {head_version} {dry_run}");
        assert_all(&head);
        assert_all(&writes);
    }
}

struct LaterHistory {
    name: &'static str,
    commits: &'static [(&'static str, &'static [&'static str])],
    /// The version at each later commit the run has to read.
    manifests: &'static [(&'static str, &'static str)],
    skip: Option<AdvancedBaseSkip>,
}

const LATER_HISTORIES: [LaterHistory; 5] = [
    LaterHistory {
        name: "reverted, then merged again with a fix that a tag here would miss",
        commits: &[("revertsha", &["validatedsha"]), ("advancedsha", &["revertsha"])],
        manifests: &[("revertsha", "0.2.2"), ("advancedsha", "0.2.3")],
        skip: Some(AdvancedBaseSkip::Withdrawn),
    },
    LaterHistory {
        name: "reverted by a merge, then merged again",
        commits: &[
            ("sidesha", &["validatedsha"]),
            ("revertsha", &["validatedsha", "sidesha"]),
            ("advancedsha", &["revertsha"]),
        ],
        manifests: &[("revertsha", "0.2.2"), ("advancedsha", "0.2.3")],
        skip: Some(AdvancedBaseSkip::Withdrawn),
    },
    LaterHistory {
        // `sidesha` has no manifest here, so reading it would fail the run.
        name: "a merged pull request that was opened before the release",
        commits: &[("sidesha", &["oldsha"]), ("advancedsha", &["validatedsha", "sidesha"])],
        manifests: &[("advancedsha", "0.2.3")],
        skip: None,
    },
    LaterHistory {
        name: "the validated commit was merged into another line",
        commits: &[("othersha", &["oldsha"]), ("advancedsha", &["othersha", "validatedsha"])],
        manifests: &[],
        skip: Some(AdvancedBaseSkip::HistoryUnclear),
    },
    LaterHistory {
        name: "a manifest in between that cannot be read",
        commits: &[("brokensha", &["validatedsha"]), ("advancedsha", &["brokensha"])],
        manifests: &[("brokensha", "next"), ("advancedsha", "0.2.3")],
        skip: Some(AdvancedBaseSkip::HistoryUnclear),
    },
];

/// What the branch did after the validated commit decides, not only where it
/// ended up.
#[test]
fn every_later_state_of_the_branch_counts() {
    for case in LATER_HISTORIES {
        for (first_read, dry_run) in
            [("advancedsha", false), ("validatedsha", false), ("advancedsha", true)]
        {
            let temp_dir = write_fixture_repo();
            let mut server = Server::new();
            let _first = mock_head_ref(&mut server, first_read, 1);
            let _last = mock_head_ref(&mut server, "advancedsha", 1);
            let _relation = mock_relation(&mut server, "ahead", 2);
            let _validated = mock_manifest_at(&mut server, "validatedsha", "0.2.3");
            let history = mock_history(&mut server, case.commits);
            let _manifests: Vec<_> = case
                .manifests
                .iter()
                .flat_map(|(sha, version)| mock_later_manifest(&mut server, sha, version))
                .collect();
            let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
            let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
            let expected = match case.skip {
                Some(skip) => ReleaseOutcome::SkippedAdvancedBase(skip),
                None if dry_run => ReleaseOutcome::DryRun,
                None => ReleaseOutcome::Released,
            };
            let writes = if expected == ReleaseOutcome::Released {
                mock_tagging(&mut server)
            } else {
                mock_no_writes(&mut server)
            };
            let mut release_options = create_pr_options(temp_dir.path());
            release_options.dry_run = dry_run;

            let report = run(&server, &release_options).expect("a decided run");

            assert_eq!(report.outcome, expected, "{}, {first_read} {dry_run}", case.name);
            history.assert();
            assert_all(&writes);
        }
    }
}

/// A run far behind the branch leaves the version to the run for the head
/// instead of reading every commit.
#[test]
fn a_commit_far_behind_the_branch_is_left_to_the_current_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _head = mock_head_ref(&mut server, "advancedsha", 2);
    let _relation = mock_relation(&mut server, "ahead", 2);
    let _validated = mock_manifest_at(&mut server, "validatedsha", "0.2.3");
    let shas: Vec<String> = std::iter::once(String::from("validatedsha"))
        .chain((1..=100).map(|index| format!("later{index}")))
        .chain([String::from("advancedsha")])
        .collect();
    let parents: Vec<[&str; 1]> = shas.iter().map(|sha| [sha.as_str()]).collect();
    let commits: Vec<(&str, &[&str])> =
        shas[1..].iter().zip(&parents).map(|(sha, parent)| (sha.as_str(), &parent[..])).collect();
    let history = mock_history(&mut server, &commits);
    let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("skipped release");

    assert_eq!(
        report.outcome,
        ReleaseOutcome::SkippedAdvancedBase(AdvancedBaseSkip::HistoryUnclear)
    );
    history.assert();
    assert_all(&no_writes);
}

/// The same timing, but nobody named a validated commit. The exception must
/// not apply to whatever head the run happened to read first.
#[test]
fn a_run_without_an_expected_head_cannot_use_the_exception() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _first = mock_head_ref(&mut server, "validatedsha", 1);
    let _second = mock_head_ref(&mut server, "advancedsha", 1);
    let _relation = mock_relation(&mut server, "ahead", 1);
    let _manifest = mock_manifest(&mut server, "0.2.3");
    let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let result =
        publisher(&server).with_advanced_base(true).release(&create_pr_options(temp_dir.path()));

    assert_all(&no_writes);
    let error = result.expect_err("the exception needs a validated commit");
    assert!(error.to_string().contains("requires the expected head"), "{error:#}");
}

/// The commit merged during the run is released first and holds the major
/// alias. The older release must not take the alias or the latest mark back,
/// whether the merge shows on the last read of the branch or comes after it.
#[test]
fn a_merge_released_during_the_run_stays_ahead() {
    for last_read in ["advancedsha", "validatedsha"] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let first = mock_head_ref(&mut server, "validatedsha", 1);
        let second = mock_head_ref(&mut server, last_read, 1);
        let _relation = mock_relation(&mut server, "ahead", 1);
        let _manifest = mock_manifest(&mut server, "0.2.3");
        let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
        let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
        let alias = r#"{"ref":"refs/tags/v0","object":{"sha":"advancedsha"}}"#;
        let _alias = mock_tag_lookup(&mut server, "v0", 200, alias);
        let alias_ahead = server
            .mock("GET", "/repos/acme/demo/compare/validatedsha...refs%2Ftags%2Fv0?per_page=1")
            .with_status(200)
            .with_body(r#"{"status":"ahead"}"#)
            .create();
        let tagging = mock_tagging(&mut server);
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.update_major_alias = true;

        let report = run(&server, &release_options).expect("tagged release");

        assert_eq!(report.outcome, ReleaseOutcome::Released, "{last_read}");
        assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
        assert_eq!((report.major_alias, report.major_alias_warning), (None, None));
        assert_all(&tagging);
        assert_all(&[first, second, alias_ahead]);
    }
}

/// The same timing with a checkout of another commit: the head still matches
/// at first, so the version must be checked before the branch moves.
#[test]
fn a_merge_during_the_run_cannot_let_another_checkout_choose_the_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let first = mock_head_ref(&mut server, "validatedsha", 1);
    let _second = mock_head_ref(&mut server, "advancedsha", 1);
    let _relation = mock_relation(&mut server, "ahead", 1);
    let manifest = mock_manifest_at(&mut server, "validatedsha", "0.2.2");
    let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let error = run(&server, &create_pr_options(temp_dir.path()))
        .expect_err("the manifest must match the validated commit");

    assert!(error.to_string().contains("Cargo.toml"), "{error:#}");
    assert_all(&manifest);
    assert_all(&no_writes);
    first.assert();
}

/// Without a merged version there is nothing an older commit may release: a
/// proposal from it would be built on a stale base.
#[test]
fn an_older_commit_never_bumps_proposes_or_corrects() {
    for (tags, base_tag, range, skip) in [
        // Released already; the fix after it belongs to the current head.
        (super::TAGS_V023, "v0.2.3", FEAT_AND_FIX, AdvancedBaseSkip::NothingPending),
        // Merged as a patch, but its range needs a minor release.
        (TAGS_V022, "v0.2.2", FEAT_AND_FIX, AdvancedBaseSkip::VersionTooLow),
        // A later commit was tagged with a higher version in the meantime.
        (
            r#"[{"name":"v0.2.4","commit":{"sha":"latersha"}}]"#,
            "v0.2.4",
            super::CHORE_ONLY,
            AdvancedBaseSkip::NothingPending,
        ),
    ] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let head = mock_head_ref(&mut server, "advancedsha", 1);
        let relation = mock_relation(&mut server, "ahead", 1);
        let _manifest = mock_manifest(&mut server, "0.2.3");
        let range = mock_range(&mut server, tags, base_tag, range);
        let no_writes = mock_no_writes(&mut server);

        let report = run(&server, &create_pr_options(temp_dir.path())).expect("skipped release");

        assert_eq!(report.outcome, ReleaseOutcome::SkippedAdvancedBase(skip), "{tags}");
        assert_eq!(report.tag, None);
        assert_all(&range);
        assert_all(&no_writes);
        assert_all(&[head, relation]);
    }
}

/// The gate reads every release tag, so the publisher must not miss one behind
/// a thousand others: it would take the version for a first release and tag a
/// patch although its range needs a minor release.
#[test]
fn a_release_tag_after_a_thousand_others_still_sets_the_range() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _head = mock_head_ref(&mut server, "advancedsha", 1);
    let _relation = mock_relation(&mut server, "ahead", 1);
    let _manifest = mock_manifest(&mut server, "0.2.3");
    let others: Vec<String> =
        (0..100).map(|index| format!(r#"{{"name":"nightly-{index}"}}"#)).collect();
    let others = format!("[{}]", others.join(","));
    let pages: Vec<Mock> = (1..=11)
        .map(|page| {
            server
                .mock("GET", format!("/repos/acme/demo/tags?per_page=100&page={page}").as_str())
                .with_status(200)
                .with_body(if page == 11 { TAGS_V022 } else { &others })
                .create()
        })
        .collect();
    let range = mock_compare(&mut server, "v0.2.2", FEAT_AND_FIX);
    let no_writes = mock_no_writes(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("skipped release");

    assert_eq!(
        report.outcome,
        ReleaseOutcome::SkippedAdvancedBase(AdvancedBaseSkip::VersionTooLow)
    );
    assert_eq!(report.tag, None);
    assert_all(&pages);
    range.assert();
    assert_all(&no_writes);
}

#[test]
fn a_commit_outside_the_branch_history_is_refused() {
    for status in ["diverged", "behind"] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _head = mock_head_ref(&mut server, "advancedsha", 1);
        let relation = mock_relation(&mut server, status, 1);
        let no_writes = mock_no_writes(&mut server);

        let error = run(&server, &create_pr_options(temp_dir.path()))
            .expect_err("only a commit on the branch may be tagged");

        assert!(error.to_string().contains("does not match expected head validatedsha"));
        relation.assert();
        assert_all(&no_writes);
    }
}

/// Direct releases, the split phases and staged files all commit to the
/// branch, so they keep the exact-head guard.
#[test]
fn runs_that_commit_keep_the_exact_head_guard() {
    let changes: [fn(&mut ReleaseOptions); 4] = [
        |options| options.create_pr = false,
        |options| options.phase = ReleasePhase::Bump,
        |options| options.phase = ReleasePhase::Tag,
        |options| options.extra_files = vec![PathBuf::from("pin.txt")],
    ];
    for change in changes {
        let temp_dir = write_fixture_repo();
        fs::write(temp_dir.path().join("pin.txt"), "pin").expect("write extra file");
        let mut server = Server::new();
        let _head = mock_head_ref(&mut server, "advancedsha", 1);
        let no_relation = mock_relation(&mut server, "ahead", 0);
        let no_writes = mock_no_writes(&mut server);
        let mut release_options = create_pr_options(temp_dir.path());
        change(&mut release_options);

        let error = run(&server, &release_options).expect_err("exact head required");

        assert!(error.to_string().contains("does not match expected head validatedsha"));
        no_relation.assert();
        assert_all(&no_writes);
    }
}

/// A proposal is built on the head it analyzed, so a merge during the run
/// still ends it.
#[test]
fn a_proposal_still_stops_when_the_branch_moves_during_the_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _first = mock_head_ref(&mut server, "validatedsha", 1);
    let _second = mock_head_ref(&mut server, "advancedsha", 1);
    let no_relation = mock_relation(&mut server, "ahead", 0);
    let _manifest = mock_manifest(&mut server, "0.2.3");
    let _range = mock_range(&mut server, super::TAGS_V023, "v0.2.3", FEAT_AND_FIX);
    let _lookup = mock_tag_lookup(&mut server, "v0.3.0", 404, NOT_FOUND);
    let _branch = super::mock_missing_release_branch(&mut server);
    let _commit = server
        .mock("GET", "/repos/acme/demo/git/commits/validatedsha")
        .with_status(200)
        .with_body(r#"{"sha":"validatedsha","tree":{"sha":"basetreesha"}}"#)
        .create();
    let _objects = ["blobs", "trees", "commits"].map(|kind| {
        server
            .mock("POST", format!("/repos/acme/demo/git/{kind}").as_str())
            .with_status(201)
            .with_body(r#"{"sha":"objectsha"}"#)
            .create()
    });
    let no_tag = mock_tag_object(&mut server).expect(0);
    let no_proposal = server.mock("POST", "/repos/acme/demo/pulls").expect(0).create();

    let error = run(&server, &create_pr_options(temp_dir.path()))
        .expect_err("a stale proposal must not be opened");

    assert!(error.to_string().contains("requested release was not performed"));
    no_relation.assert();
    no_tag.assert();
    no_proposal.assert();
}

#[derive(serde::Deserialize)]
struct PendingCase {
    version: String,
    prefix: String,
    tags: Vec<String>,
    pending: bool,
}

#[derive(serde::Deserialize)]
struct PendingCases {
    case: Vec<PendingCase>,
}

/// Mocks every read for `case` on a commit the branch has moved past.
fn mock_pending_case(server: &mut ServerGuard, case: &PendingCase) -> Vec<Mock> {
    let tags = case
        .tags
        .iter()
        .map(|name| format!(r#"{{"name":"{name}","commit":{{"sha":"tagsha"}}}}"#))
        .collect::<Vec<_>>()
        .join(",");
    let mut mocks = mock_manifest(server, &case.version);
    mocks.push(mock_head_ref(server, "advancedsha", 1));
    mocks.push(mock_relation(server, "ahead", 1));
    mocks.push(mock_tags(server, &format!("[{tags}]")));
    for (path, status, body) in [
        ("compare/.*validatedsha.per_page=100", 200, r#"{"total_commits":0,"commits":[]}"#),
        ("commits", 200, "[]"),
        ("git/ref/tags/", 404, NOT_FOUND),
    ] {
        let path = Matcher::Regex(format!("^/repos/acme/demo/{path}"));
        mocks.push(server.mock("GET", path).with_status(status).with_body(body).create());
    }
    mocks
}

/// The workflow gate decides with `scripts/pending_release.py` whether a
/// version is still untagged. Both must agree, so both run the same cases.
#[test]
fn the_gate_and_the_publisher_agree_on_pending_versions() {
    let cases: PendingCases =
        toml_edit::de::from_str(include_str!("../scripts/pending_release_cases.toml"))
            .expect("shared cases");
    for case in cases.case {
        let temp_dir = write_fixture_repo();
        let manifest = format!("[package]\nname = \"demo\"\nversion = \"{}\"\n", case.version);
        fs::write(temp_dir.path().join("Cargo.toml"), manifest).expect("write manifest");
        let mut server = Server::new();
        let _reads = mock_pending_case(&mut server, &case);
        let no_writes = mock_no_writes(&mut server);
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.tag_prefix.clone_from(&case.prefix);
        release_options.dry_run = true;

        let report = run(&server, &release_options).expect("pending check");

        let expected = if case.pending {
            ReleaseOutcome::DryRun
        } else {
            ReleaseOutcome::SkippedAdvancedBase(AdvancedBaseSkip::NothingPending)
        };
        assert_eq!(report.outcome, expected, "{} with {:?}", case.version, case.tags);
        assert_all(&no_writes);
    }
}

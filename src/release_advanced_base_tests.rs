//! Tag a merged release whose checks finished after the branch moved on.

use std::{fs, path::PathBuf};

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FEAT_AND_FIX, FIX_THEN_MERGED_RELEASE, ReleaseOptions, ReleaseOutcome, ReleasePhase,
    mock_head_ref, mock_tag_lookup, mock_tag_object, mock_tags, options, publisher,
    write_fixture_repo,
};
use crate::ReleaseReport;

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

fn mock_range(server: &mut ServerGuard, tags: &str, base_tag: &str, range: &str) -> Vec<Mock> {
    vec![
        mock_tags(server, tags),
        server
            .mock(
                "GET",
                format!("/repos/acme/demo/compare/{base_tag}...validatedsha?per_page=100&page=1")
                    .as_str(),
            )
            .with_status(200)
            .with_body(range)
            .create(),
    ]
}

fn mock_no_writes(server: &mut ServerGuard) -> Vec<Mock> {
    ["POST", "PATCH", "PUT", "DELETE"]
        .map(|method| server.mock(method, Matcher::Any).expect(0).create())
        .into()
}

/// The tag and the release, both on `validatedsha`, and no branch update.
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
    let range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let lookup = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let tagging = mock_tagging(&mut server);

    let report = run(&server, &create_pr_options(temp_dir.path())).expect("tagged release");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.commit_sha.as_deref(), Some("validatedsha"));
    assert_all(&range);
    assert_all(&tagging);
    assert_all(&[head, relation, lookup]);
}

/// The branch moves between the analysis and the tag.
#[test]
fn a_merge_during_the_run_does_not_stop_the_tag() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let first = mock_head_ref(&mut server, "validatedsha", 1);
    let second = mock_head_ref(&mut server, "advancedsha", 1);
    let relation = mock_relation(&mut server, "ahead", 1);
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

/// Without a merged version there is nothing an older commit may release: a
/// proposal from it would be built on a stale base.
#[test]
fn an_older_commit_never_bumps_proposes_or_corrects() {
    for (tags, base_tag, range) in [
        // Released already; the fix after it belongs to the current head.
        (super::TAGS_V023, "v0.2.3", FEAT_AND_FIX),
        // Merged as a patch, but its range needs a minor release.
        (TAGS_V022, "v0.2.2", FEAT_AND_FIX),
        // A later commit was tagged with a higher version in the meantime.
        (r#"[{"name":"v0.2.4","commit":{"sha":"latersha"}}]"#, "v0.2.4", super::CHORE_ONLY),
    ] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let head = mock_head_ref(&mut server, "advancedsha", 1);
        let relation = mock_relation(&mut server, "ahead", 1);
        let range = mock_range(&mut server, tags, base_tag, range);
        let no_writes = mock_no_writes(&mut server);

        let report = run(&server, &create_pr_options(temp_dir.path())).expect("skipped release");

        assert_eq!(report.outcome, ReleaseOutcome::SkippedAdvancedBase, "{tags}");
        assert_eq!(report.tag, None);
        assert_all(&range);
        assert_all(&no_writes);
        assert_all(&[head, relation]);
    }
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

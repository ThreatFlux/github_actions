//! The dated changelog section in a release proposal.

use std::{fs, path::PathBuf};

use mockito::{Matcher, Mock, Server, ServerGuard};
use tempfile::TempDir;

use super::{
    FEAT_AND_FIX, mock_analysis, mock_missing_release_branch, mock_strict_finalize,
    mock_strict_pipeline, options, publisher, write_fixture_repo,
};
use crate::{
    changelog,
    release::{ReleaseOptions, ReleaseOutcome, ReleaseReport},
};

const CHANGELOG: &str =
    "# Changelog\n\n## [Unreleased]\n\n### Fixed\n\n- A bug.\n\n## [0.2.3] - 2026-01-01\n";

fn fixture_repo_with_changelog() -> TempDir {
    let temp_dir = write_fixture_repo();
    fs::write(temp_dir.path().join("CHANGELOG.md"), CHANGELOG).expect("write changelog");
    temp_dir
}

fn proposal_options(temp_dir: &TempDir) -> ReleaseOptions {
    let mut release_options = options(temp_dir.path());
    release_options.create_pr = true;
    release_options.changelog_file = Some(PathBuf::from("CHANGELOG.md"));
    release_options
}

/// Accepts the version bump and a changelog whose new section is dated `date`.
fn mock_proposed_files(server: &mut ServerGuard, date: &str) -> Vec<Mock> {
    vec![
        server
            .mock("GET", "/repos/acme/demo/git/commits/basecommitsha")
            .with_status(200)
            .with_body(r#"{"sha":"basecommitsha","tree":{"sha":"basetreesha"}}"#)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/blobs")
            .match_body(Matcher::Regex(r#"version = \\"0\.3\.0\\""#.into()))
            .with_status(201)
            .with_body(r#"{"sha":"manifestblobsha"}"#)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/blobs")
            .match_body(Matcher::PartialJsonString(
                serde_json::json!({
                    "content": format!("# Changelog\n\n## [Unreleased]\n\n## [0.3.0] - {date}\n\n### Fixed\n\n- A bug.\n\n## [0.2.3] - 2026-01-01\n")
                })
                .to_string(),
            ))
            .with_status(201)
            .with_body(r#"{"sha":"changelogblobsha"}"#)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/trees")
            .match_body(Matcher::AllOf(vec![
                Matcher::Regex(r#""path":"Cargo\.toml""#.into()),
                Matcher::Regex(r#""path":"CHANGELOG\.md","mode":"100644","type":"blob","sha":"changelogblobsha""#.into()),
            ]))
            .with_status(201)
            .with_body(r#"{"sha":"treesha"}"#)
            .create(),
    ]
}

fn propose(server: &ServerGuard, temp_dir: &TempDir) -> ReleaseReport {
    publisher(server).release(&proposal_options(temp_dir)).expect("release report")
}

#[test]
fn a_proposal_dates_the_changelog_section_it_releases() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let _branch = mock_missing_release_branch(&mut server);
    let files = mock_proposed_files(&mut server, &changelog::today());
    let commit = server
        .mock("POST", "/repos/acme/demo/git/commits")
        .with_status(201)
        .with_body(r#"{"sha":"newcommitsha"}"#)
        .create();
    let _ref =
        server.mock("POST", "/repos/acme/demo/git/refs").with_status(201).with_body("{}").create();
    let _pulls = server
        .mock("GET", Matcher::Regex("^/repos/acme/demo/pulls".into()))
        .with_status(200)
        .with_body("[]")
        .create();
    let _create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .with_status(201)
        .with_body(r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#)
        .create();

    let report = propose(&server, &temp_dir);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert!(report.files_updated.iter().any(|file| file.ends_with("CHANGELOG.md")));
    for mock in files {
        mock.assert();
    }
    commit.assert();
    let kept = fs::read_to_string(temp_dir.path().join("CHANGELOG.md")).expect("read changelog");
    assert_eq!(kept, CHANGELOG, "the checkout stays as it was");
}

/// The proposal for this base was made on an earlier day. The same date makes
/// the same tree, and then the commit stays too.
#[test]
fn a_later_run_on_the_same_base_keeps_the_proposed_date() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let files = mock_proposed_files(&mut server, "2026-12-30");
    let _branch = server
        .mock("GET", "/repos/acme/demo/git/ref/heads/automation/release")
        .expect_at_least(1)
        .with_status(200)
        .with_body(r#"{"object":{"sha":"proposalsha"}}"#)
        .create();
    let _proposal = server
        .mock("GET", "/repos/acme/demo/git/commits/proposalsha")
        .expect_at_least(1)
        .with_status(200)
        .with_body(
            r#"{"sha":"proposalsha","tree":{"sha":"treesha"},"parents":[{"sha":"basecommitsha"}]}"#,
        )
        .create();
    let _tree = server
        .mock("GET", "/repos/acme/demo/git/trees/proposalsha?recursive=1")
        .expect_at_least(1)
        .with_status(200)
        .with_body(r#"{"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"proposedmanifest"},{"path":"CHANGELOG.md","mode":"100644","type":"blob","sha":"proposedchangelog"}],"truncated":false}"#)
        .create();
    for (blob, body) in [
        ("proposedmanifest", "[package]\nname = \"demo\"\nversion = \"0.3.0\"\n"),
        ("proposedchangelog", "## [Unreleased]\n\n## [0.3.0] - 2026-12-30\n"),
    ] {
        server
            .mock("GET", format!("/repos/acme/demo/git/blobs/{blob}").as_str())
            .with_status(200)
            .with_body(body)
            .create();
    }
    let pull = r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#;
    let _pulls = server
        .mock("GET", Matcher::Regex("^/repos/acme/demo/pulls".into()))
        .expect_at_least(1)
        .with_status(200)
        .with_body(format!("[{pull}]"))
        .create();
    let _update =
        server.mock("PATCH", "/repos/acme/demo/pulls/88").with_status(200).with_body(pull).create();
    let commit = server.mock("POST", "/repos/acme/demo/git/commits").expect(0).create();

    let report = propose(&server, &temp_dir);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestUpdated);
    assert_eq!(report.commit_sha.as_deref(), Some("proposalsha"));
    for mock in files {
        mock.assert();
    }
    commit.assert();
}

#[test]
fn a_missing_changelog_stops_the_release_before_any_write() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 1, FEAT_AND_FIX);
    let _branch = mock_missing_release_branch(&mut server);
    let blobs = server.mock("POST", "/repos/acme/demo/git/blobs").expect(0).create();

    let error =
        publisher(&server).release(&proposal_options(&temp_dir)).expect_err("missing changelog");

    assert!(format!("{error:#}").contains("CHANGELOG.md"), "{error:#}");
    blobs.assert();
}

#[test]
fn a_release_without_the_option_leaves_the_changelog_alone() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let _pipeline = mock_strict_pipeline(&mut server);
    let _finalize = mock_strict_finalize(&mut server);

    let report = publisher(&server).release(&options(temp_dir.path())).expect("release report");

    assert_eq!(report.files_updated.len(), 1);
}

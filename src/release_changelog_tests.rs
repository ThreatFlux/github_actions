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
    conventional::BumpLevel,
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

/// The changelog of the released commit, which the checkout need not match.
fn mock_changelog_at_base(server: &mut ServerGuard, changelog: &str) -> Vec<Mock> {
    let tree = r#"{"tree":[{"path":"CHANGELOG.md","mode":"100644","type":"blob","sha":"basechangelog"}],"truncated":false}"#;
    [("git/trees/basecommitsha?recursive=1", tree), ("git/blobs/basechangelog", changelog)]
        .into_iter()
        .map(|(path, body)| {
            server
                .mock("GET", format!("/repos/acme/demo/{path}").as_str())
                .with_status(200)
                .with_body(body)
                .create()
        })
        .collect()
}

/// The released commit holds these files, but no changelog.
fn mock_cargo_files_at_base(server: &mut ServerGuard) -> Vec<Mock> {
    let entries = ["Cargo.toml", "Cargo.lock", "pin.txt"].map(|path| {
        serde_json::json!({"path": path, "mode": "100644", "type": "blob", "sha": "anyblob"})
    });
    let tree = serde_json::json!({"tree": entries, "truncated": false}).to_string();
    vec![
        server
            .mock("GET", "/repos/acme/demo/git/trees/basecommitsha?recursive=1")
            .with_status(200)
            .with_body(tree)
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/blobs/anyblob")
            .with_status(200)
            .with_body("text\n")
            .create(),
    ]
}

/// Accepts the version bump and a changelog whose new section is dated `date`.
fn mock_proposed_files(server: &mut ServerGuard, date: &str) -> Vec<Mock> {
    mock_proposed_section(server, &format!("## [0.3.0] - {date}\n\n### Fixed\n\n- A bug."))
}

fn mock_proposed_section(server: &mut ServerGuard, section: &str) -> Vec<Mock> {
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
                    "content": format!("# Changelog\n\n## [Unreleased]\n\n{section}\n\n## [0.2.3] - 2026-01-01\n")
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
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let files = mock_proposed_files(&mut server, &changelog::today());
    assert_first_proposal(&mut server, None, CHANGELOG, files);
}

/// Nothing tells that `Add CSV export` is a feature, so the section claims nothing.
#[test]
fn a_forced_proposal_says_when_no_commit_is_listed() {
    let mut server = Server::new();
    let commits = r#"{"total_commits":1,"commits":[{"sha":"csvaaaaaaaa","commit":{"message":"Add CSV export"},"parents":[{}]}]}"#;
    let _analysis = mock_analysis(&mut server, 1, commits);
    let section = format!(
        "## [0.3.0] - {}\n\n### Changed\n\n- No commit of this release is marked as a feature, a fix or another notable change.",
        changelog::today()
    );
    let files = mock_proposed_section(&mut server, &section);
    let source = "# Changelog\n\n## [Unreleased]\n\n## [0.2.3] - 2026-01-01\n";
    assert_first_proposal(&mut server, Some(BumpLevel::Minor), source, files);
}

/// Propose 0.3.0 for the first time and expect these `files` in it.
fn assert_first_proposal(
    server: &mut ServerGuard,
    bump: Option<BumpLevel>,
    source: &str,
    files: Vec<Mock>,
) {
    let temp_dir = fixture_repo_with_changelog();
    let _branch = mock_missing_release_branch(server);
    let _source = mock_changelog_at_base(server, source);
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

    let mut options = proposal_options(&temp_dir);
    options.bump = bump;
    let report = publisher(server).release(&options).expect("release report");

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert!(report.files_updated.iter().any(|file| file.ends_with("CHANGELOG.md")));
    for mock in files {
        mock.assert();
    }
    commit.assert();
    let kept = fs::read_to_string(temp_dir.path().join("CHANGELOG.md")).expect("read changelog");
    assert_eq!(kept, CHANGELOG, "the checkout stays as it was");
}

/// An open proposal for 0.3.0 on the current base, dated 2026-12-30.
fn mock_open_dated_proposal(server: &mut ServerGuard) {
    let pull = r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#;
    for (path, body) in [
        ("git/ref/heads/automation/release", r#"{"object":{"sha":"proposalsha"}}"#),
        (
            "git/commits/proposalsha",
            r#"{"sha":"proposalsha","message":"chore: release v0.3.0","tree":{"sha":"treesha"},"parents":[{"sha":"basecommitsha"}]}"#,
        ),
        (
            "git/trees/proposalsha?recursive=1",
            r#"{"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"proposedmanifest"},{"path":"CHANGELOG.md","mode":"100644","type":"blob","sha":"proposedchangelog"}],"truncated":false}"#,
        ),
        ("git/blobs/proposedmanifest", "[package]\nname = \"demo\"\nversion = \"0.3.0\"\n"),
        ("git/blobs/proposedchangelog", "## [Unreleased]\n\n## [0.3.0] - 2026-12-30\n"),
    ] {
        server
            .mock("GET", format!("/repos/acme/demo/{path}").as_str())
            .with_status(200)
            .with_body(body)
            .create();
    }
    server
        .mock("GET", Matcher::Regex("^/repos/acme/demo/pulls".into()))
        .with_status(200)
        .with_body(format!("[{pull}]"))
        .create();
    server.mock("PATCH", "/repos/acme/demo/pulls/88").with_status(200).with_body(pull).create();
}

/// The proposal for this base was made on an earlier day. The same date makes
/// the same tree, and then the commit stays too.
#[test]
fn a_later_run_on_the_same_base_keeps_the_proposed_date() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let _source = mock_changelog_at_base(&mut server, CHANGELOG);
    let files = mock_proposed_files(&mut server, "2026-12-30");
    mock_open_dated_proposal(&mut server);
    let commit = server.mock("POST", "/repos/acme/demo/git/commits").expect(0).create();

    let report = propose(&server, &temp_dir);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestUpdated);
    assert_eq!(report.commit_sha.as_deref(), Some("proposalsha"));
    for mock in files {
        mock.assert();
    }
    commit.assert();
}

/// The checkout is a commit behind. The entry that only the released commit has
/// must be in the proposal.
#[test]
fn a_stale_checkout_does_not_undo_newer_entries() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 2, FEAT_AND_FIX);
    let _source = mock_changelog_at_base(
        &mut server,
        &CHANGELOG.replace("- A bug.\n", "- A bug.\n- A newer one.\n"),
    );
    let _files = mock_proposed_files(&mut server, "2026-12-30");
    mock_open_dated_proposal(&mut server);
    let newer = server
        .mock("POST", "/repos/acme/demo/git/blobs")
        .match_body(Matcher::Regex(
            r"## \[0\.3\.0\] - 2026-12-30\\n\\n### Fixed\\n\\n- A bug\.\\n- A newer one\.\\n"
                .into(),
        ))
        .with_status(201)
        .with_body(r#"{"sha":"changelogblobsha"}"#)
        .create();

    propose(&server, &temp_dir);

    newer.assert();
}

#[test]
fn a_changelog_that_the_released_commit_lacks_stops_the_release() {
    let temp_dir = fixture_repo_with_changelog();
    let mut server = Server::new();
    let _analysis = mock_analysis(&mut server, 1, FEAT_AND_FIX);
    let _branch = mock_missing_release_branch(&mut server);
    let _source = mock_cargo_files_at_base(&mut server);
    let blobs = server.mock("POST", "/repos/acme/demo/git/blobs").expect(0).create();

    let error =
        publisher(&server).release(&proposal_options(&temp_dir)).expect_err("untracked changelog");

    assert!(format!("{error:#}").contains("not a regular file at basecommitsha"), "{error:#}");
    blobs.assert();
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

/// The version bump must not be replaced by the original file with a section
/// appended, however the path is spelled.
#[test]
fn a_changelog_that_the_release_rewrites_is_refused_before_any_write() {
    let temp_dir = fixture_repo_with_changelog();
    fs::create_dir(temp_dir.path().join("docs")).expect("create folder");
    fs::write(temp_dir.path().join("Cargo.lock"), "version = 4\n").expect("write lockfile");
    fs::write(temp_dir.path().join("pin.txt"), "pin\n").expect("write extra file");
    for path in ["Cargo.toml", "./Cargo.toml", "docs/../Cargo.toml", "Cargo.lock", "./pin.txt"] {
        let mut server = Server::new();
        let _analysis = mock_analysis(&mut server, 1, FEAT_AND_FIX);
        let _branch = mock_missing_release_branch(&mut server);
        let _source = mock_cargo_files_at_base(&mut server);
        let blobs = server.mock("POST", "/repos/acme/demo/git/blobs").expect(0).create();
        let mut release_options = proposal_options(&temp_dir);
        release_options.changelog_file = Some(PathBuf::from(path));
        release_options.extra_files = vec![PathBuf::from("pin.txt")];

        let error = publisher(&server).release(&release_options).expect_err("colliding changelog");

        assert!(format!("{error:#}").contains("is not a changelog"), "{path}: {error:#}");
        blobs.assert();
    }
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

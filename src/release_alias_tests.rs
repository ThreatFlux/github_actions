//! The moving major alias tag never goes back to older code.

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FEAT_AND_FIX, mock_analysis, mock_build_chain, mock_finalize_chain, mock_tag_lookup, options,
    publisher, write_fixture_repo,
};
use crate::{ReleaseOutcome, ReleaseReport};

const ALIAS_REF: &str = r#"{"ref":"refs/tags/v0","object":{"sha":"oldaliassha"}}"#;
const NOT_FOUND: &str = r#"{"message":"Not Found"}"#;
const NOT_MOVED: &str =
    "major alias tag v0 was not moved: it is not on a commit before this release";
const NOT_FAST_FORWARD: &str = r#"{"message":"Update is not a fast forward"}"#;

/// Where `v0` stands relative to the release commit: "behind" is older.
fn mock_alias_relation(server: &mut ServerGuard, status: &str) -> Mock {
    server
        .mock("GET", "/repos/acme/demo/compare/newcommitsha...refs%2Ftags%2Fv0?per_page=1")
        .expect(1)
        .with_status(200)
        .with_body(format!(r#"{{"status":"{status}"}}"#))
        .create()
}

fn mock_alias_update(server: &mut ServerGuard, force: bool, status: usize, hits: usize) -> Mock {
    server
        .mock("PATCH", "/repos/acme/demo/git/refs/tags/v0")
        .match_body(Matcher::AllOf(vec![
            Matcher::Regex(r#""sha":"newcommitsha""#.into()),
            Matcher::Regex(format!(r#""force":{force}"#)),
        ]))
        .expect(hits)
        .with_status(status)
        .with_body(if status == 200 { r#"{"ref":"refs/tags/v0"}"# } else { NOT_FAST_FORWARD })
        .create()
}

/// Releases v0.3.0 with the alias enabled.
fn release_with_alias(server: &mut ServerGuard) -> ReleaseReport {
    let temp_dir = write_fixture_repo();
    let _analysis = mock_analysis(server, 2, FEAT_AND_FIX);
    let _build = mock_build_chain(server);
    let _finalize = mock_finalize_chain(server, "v0.3.0");
    let _alias = mock_tag_lookup(server, "v0", 200, ALIAS_REF);
    let mut release_options = options(temp_dir.path());
    release_options.update_major_alias = true;

    let report = publisher(server).release(&release_options).expect("release report");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    report
}

#[test]
fn an_older_alias_moves_forward_without_force() {
    let mut server = Server::new();
    let relation = mock_alias_relation(&mut server, "behind");
    let moved = mock_alias_update(&mut server, false, 200, 1);
    let no_force = mock_alias_update(&mut server, true, 200, 0);

    assert_eq!(release_with_alias(&mut server).major_alias.as_deref(), Some("v0"));

    relation.assert();
    moved.assert();
    no_force.assert();
}

/// Another run may move it right after the last read, so it is never forced.
#[test]
fn an_alias_on_a_separate_history_is_left_alone_and_reported() {
    let mut server = Server::new();
    let first = mock_alias_relation(&mut server, "diverged");
    let second = mock_alias_relation(&mut server, "diverged");
    let refused = mock_alias_update(&mut server, false, 422, 1);
    let no_force = mock_alias_update(&mut server, true, 200, 0);

    let report = release_with_alias(&mut server);

    assert_eq!(report.major_alias, None);
    assert_eq!(report.major_alias_warning.as_deref(), Some(NOT_MOVED));
    for mock in [first, second, refused, no_force] {
        mock.assert();
    }
}

/// GitHub answers 404 when two histories share no commit at all.
#[test]
fn an_alias_on_an_unrelated_history_is_left_alone_and_reported() {
    let mut server = Server::new();
    let relation = server
        .mock("GET", "/repos/acme/demo/compare/newcommitsha...refs%2Ftags%2Fv0?per_page=1")
        .expect(2)
        .with_status(404)
        .with_body(r#"{"message":"No common ancestor between newcommitsha and refs/tags/v0."}"#)
        .create();
    let refused = mock_alias_update(&mut server, false, 422, 1);

    assert_eq!(release_with_alias(&mut server).major_alias_warning.as_deref(), Some(NOT_MOVED));

    relation.assert();
    refused.assert();
}

/// The release is out by then, and its outputs start what comes after it.
#[test]
fn an_alias_error_is_a_warning_on_a_reported_release() {
    let mut server = Server::new();
    let missing = server
        .mock("GET", "/repos/acme/demo/compare/newcommitsha...refs%2Ftags%2Fv0?per_page=1")
        .with_status(404)
        .with_body(NOT_FOUND)
        .create();
    let no_update = server
        .mock("PATCH", "/repos/acme/demo/git/refs/tags/v0")
        .match_body(Matcher::Any)
        .expect(0)
        .create();

    let report = release_with_alias(&mut server);

    let warning = report.major_alias_warning.expect("a warning");
    assert!(warning.contains("resource not found"), "{warning}");
    assert_eq!(report.major_alias, None);
    assert_eq!(report.tag.as_deref(), Some("v0.3.0"));
    assert!(report.release_url.is_some());
    missing.assert();
    no_update.assert();
}

/// Another run creates the alias on a later commit after this one saw none.
#[test]
fn an_alias_created_during_the_release_stays() {
    let mut server = Server::new();
    let missing = mock_tag_lookup(&mut server, "v0", 404, NOT_FOUND).expect(1);
    let relation = mock_alias_relation(&mut server, "ahead");
    let taken = server
        .mock("POST", "/repos/acme/demo/git/refs")
        .match_body(Matcher::Regex(r#""ref":"refs/tags/v0""#.into()))
        .expect(1)
        .with_status(422)
        .with_body(r#"{"message":"Reference already exists"}"#)
        .create();

    let report = release_with_alias(&mut server);

    assert_eq!((report.major_alias, report.major_alias_warning), (None, None));
    for mock in [missing, relation, taken] {
        mock.assert();
    }
}

/// Another run moves the alias between the comparison and the update.
#[test]
fn an_alias_that_moves_on_during_the_update_stays() {
    let mut server = Server::new();
    let before = mock_alias_relation(&mut server, "behind");
    let after = mock_alias_relation(&mut server, "ahead");
    let refused = mock_alias_update(&mut server, false, 422, 1);
    let no_force = mock_alias_update(&mut server, true, 200, 0);

    let report = release_with_alias(&mut server);

    assert_eq!((report.major_alias, report.major_alias_warning), (None, None));

    for mock in [before, after, refused, no_force] {
        mock.assert();
    }
}

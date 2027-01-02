//! Regression tests for the release-pull-request (`create_pr`) cycle.
//!
//! Before v0.7.5 a merged release pull request was never tagged: the next run
//! measured the range from the previous tag, still found the fix the merged
//! pull request had already covered, bumped the merged manifest version again,
//! and opened another release pull request (`threatflux-atlassian` merged #86
//! for 0.5.1, and the next run opened #87 for 0.5.2). These tests replay that
//! sequence and assert the cycle converges: the merged version is tagged
//! exactly once, the following run is a no-op, and a dry run of either step
//! writes nothing.

use std::{fs, path::Path};

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FIX_THEN_MERGED_RELEASE, mock_build_chain, mock_build_chain_with_parents, mock_head_ref,
    mock_missing_release_branch, mock_tag_lookup, mock_tags, options, publisher,
    write_fixture_repo,
};
use crate::{
    BumpLevel, ReleaseOptions, ReleaseOutcome, ReleaseReport, changelog, conventional,
    github::CommitInfo,
};

const BREAKING_AFTER_RELEASE: &str = r#"{"total_commits":3,"commits":[{"sha":"fixbbbbbbbb","commit":{"message":"fix(testkit): stop log capture racing"},"parents":[{}]},{"sha":"releasecccc","commit":{"message":"chore: release v0.2.3 (#86)"},"parents":[{}]},{"sha":"breakingddd","commit":{"message":"feat(api)!: remove the legacy endpoint"},"parents":[{}]}]}"#;
/// Only the GitHub two-parent merge carries the major marker.
const BREAKING_MERGE: &str = r#"{
    "sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "commit":{"message":"Merge pull request #28 from acme/api\n\nfeat(api)!: replace the endpoint"},
    "parents":[{"sha":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},{"sha":"cccccccccccccccccccccccccccccccccccccccc"}]
}"#;

fn breaking_merge_range(reviewed_head: Option<&str>) -> String {
    let Some(reviewed_head) = reviewed_head else {
        return format!(r#"{{"total_commits":1,"commits":[{BREAKING_MERGE}]}}"#);
    };
    format!(
        r#"{{"total_commits":2,"commits":[{BREAKING_MERGE},{{
            "sha":"{reviewed_head}",
            "commit":{{"message":"Merge pull request #88 from acme/automation/release\n\nchore(release): v1.0.0"}},
            "parents":[{{"sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}},{{"sha":"dddddddddddddddddddddddddddddddddddddddd"}}]
        }}]}}"#
    )
}

fn mock_breaking_pr_merge(server: &mut ServerGuard, title: &str) -> Mock {
    server
        .mock("GET", "/repos/acme/demo/pulls/28")
        .with_status(200)
        .with_body(format!(
            r#"{{"merged":true,"merge_commit_sha":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","title":"{title}"}}"#
        ))
        .create()
}

fn mock_unused_merge_default(server: &mut ServerGuard, setting: &str) -> Mock {
    server
        .mock("GET", "/repos/acme/demo")
        .with_status(200)
        .with_body(format!(r#"{{"default_branch":"main","merge_commit_message":"{setting}"}}"#))
        .expect(0)
        .create()
}

/// What lands after the merged release is tagged: tooling-only commits.
const CI_ONLY: &str = r#"{"total_commits":1,"commits":[{"sha":"ciddddddddd","commit":{"message":"ci: repin release automation"},"parents":[{}]}]}"#;
const NEXT_FIX: &str = r#"{"total_commits":1,"commits":[{"sha":"fixeeeeeeee","commit":{"message":"fix: repair another thing"},"parents":[{}]}]}"#;
const EMPTY_RANGE: &str = r#"{"total_commits":0,"commits":[]}"#;
const TAGS_V022: &str = r#"[{"name":"v0.2.2","commit":{"sha":"tag022sha"}}]"#;
const TAGS_V023_V022: &str = r#"[{"name":"v0.2.3","commit":{"sha":"basecommitsha"}},{"name":"v0.2.2","commit":{"sha":"tag022sha"}}]"#;
const NOT_FOUND: &str = r#"{"message":"Not Found"}"#;
const FIND_RELEASE_PR: &str =
    "/repos/acme/demo/pulls?state=open&head=acme%3Aautomation%2Frelease&base=main&per_page=100";

/// Read-side mocks: the head ref (read `head_hits` times), the tag listing,
/// and the range from `base_tag` to the head.
fn mock_range(
    server: &mut ServerGuard,
    head_hits: usize,
    tags: &str,
    base_tag: &str,
    range: &str,
) -> Vec<Mock> {
    vec![
        mock_head_ref(server, "basecommitsha", head_hits),
        mock_tags(server, tags),
        server
            .mock(
                "GET",
                format!("/repos/acme/demo/compare/{base_tag}...basecommitsha?per_page=100&page=1")
                    .as_str(),
            )
            .with_status(200)
            .with_body(range)
            .create(),
    ]
}

/// Main holds the merged 0.2.3 bump, only v0.2.2 is tagged, and v0.2.3 does
/// not exist yet.
fn mock_merged_release_state(server: &mut ServerGuard, head_hits: usize) -> Vec<Mock> {
    let mut mocks = mock_range(server, head_hits, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    mocks.push(mock_tag_lookup(server, "v0.2.3", 404, NOT_FOUND));
    mocks
}

/// Mocks each `(method, path)` endpoint expecting zero hits.
fn mock_never(server: &mut ServerGuard, endpoints: &[(&str, &str)]) -> Vec<Mock> {
    endpoints.iter().map(|(method, path)| server.mock(method, *path).expect(0).create()).collect()
}

/// Every endpoint that would write to the repository, each expected zero
/// times.
fn mock_no_writes(server: &mut ServerGuard) -> Vec<Mock> {
    mock_never(
        server,
        &[
            ("POST", "/repos/acme/demo/git/blobs"),
            ("POST", "/repos/acme/demo/git/trees"),
            ("POST", "/repos/acme/demo/git/commits"),
            ("POST", "/repos/acme/demo/git/tags"),
            ("POST", "/repos/acme/demo/git/refs"),
            ("PATCH", "/repos/acme/demo/git/refs/heads/main"),
            ("PATCH", "/repos/acme/demo/git/refs/heads/automation/release"),
            ("POST", "/repos/acme/demo/releases"),
            ("POST", "/repos/acme/demo/pulls"),
        ],
    )
}

fn mock_no_tagging(server: &mut ServerGuard) -> Vec<Mock> {
    mock_never(
        server,
        &[
            ("POST", "/repos/acme/demo/git/tags"),
            ("POST", "/repos/acme/demo/releases"),
            ("PATCH", "/repos/acme/demo/git/refs/heads/main"),
        ],
    )
}

/// Tagging the merged release needs no rewrite, so it creates no commit and
/// writes neither branch nor pull request.
fn mock_no_commit_or_branch_writes(server: &mut ServerGuard) -> Vec<Mock> {
    mock_never(
        server,
        &[
            ("POST", "/repos/acme/demo/git/blobs"),
            ("POST", "/repos/acme/demo/git/commits"),
            ("PATCH", "/repos/acme/demo/git/refs/heads/main"),
            ("PATCH", "/repos/acme/demo/git/refs/heads/automation/release"),
            ("POST", "/repos/acme/demo/pulls"),
        ],
    )
}

/// Release-pull-request reads a run that only tags, or only analyzes, must
/// never reach: it has no release branch to refresh and no pull request to
/// find.
fn mock_no_pull_request_lookups(server: &mut ServerGuard) -> Vec<Mock> {
    vec![
        server.mock("GET", "/repos/acme/demo/git/ref/heads/automation/release").expect(0).create(),
        server.mock("GET", Matcher::Regex(r"^/repos/acme/demo/pulls".into())).expect(0).create(),
    ]
}

/// A write expected exactly once, with a body matching every pattern.
fn mock_once(
    server: &mut ServerGuard,
    method: &str,
    path: &str,
    patterns: &[&str],
    response: &str,
) -> Mock {
    server
        .mock(method, path)
        .match_body(Matcher::AllOf(
            patterns.iter().map(|pattern| Matcher::Regex((*pattern).to_owned())).collect(),
        ))
        .expect(1)
        .with_status(201)
        .with_body(response)
        .create()
}

/// The annotated v0.2.3 tag on the merged head, its ref, and its Release.
fn mock_tag_and_release_v023(server: &mut ServerGuard) -> Vec<Mock> {
    vec![
        mock_once(
            server,
            "POST",
            "/repos/acme/demo/git/tags",
            &[r#""tag":"v0\.2\.3""#, r#""object":"basecommitsha""#],
            r#"{"sha":"tagobjectsha"}"#,
        ),
        mock_once(
            server,
            "POST",
            "/repos/acme/demo/git/refs",
            &[r#""ref":"refs/tags/v0\.2\.3""#, r#""sha":"tagobjectsha""#],
            r#"{"ref":"refs/tags/v0.2.3"}"#,
        ),
        mock_once(
            server,
            "POST",
            "/repos/acme/demo/releases",
            &[r#""tag_name":"v0\.2\.3""#, r#""target_commitish":"basecommitsha""#, "### Bug Fixes"],
            r#"{"html_url":"https://github.com/acme/demo/releases/tag/v0.2.3"}"#,
        ),
    ]
}

/// A missing release branch, its creation at the bump commit, and a new
/// pull request titled for the selected version.
fn mock_open_release_pull_request(server: &mut ServerGuard, version: &str) -> Vec<Mock> {
    vec![
        mock_missing_release_branch(server),
        mock_once(
            server,
            "POST",
            "/repos/acme/demo/git/refs",
            &[r#""ref":"refs/heads/automation/release".*"sha":"newcommitsha""#],
            r#"{"ref":"refs/heads/automation/release"}"#,
        ),
        server.mock("GET", FIND_RELEASE_PR).with_status(200).with_body("[]").create(),
        mock_once(
            server,
            "POST",
            "/repos/acme/demo/pulls",
            &[&format!(r#""title":"chore\(release\): v{}""#, regex::escape(version))],
            r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#,
        ),
    ]
}

/// Asserts every mock's hit expectation; mockito does not assert on drop.
fn assert_all(mocks: &[Mock]) {
    for mock in mocks {
        mock.assert();
    }
}

/// Release options for the release-pull-request mode, optionally dry.
fn create_pr_options(repo_root: &Path, dry_run: bool) -> ReleaseOptions {
    let mut release_options = options(repo_root);
    release_options.create_pr = true;
    release_options.dry_run = dry_run;
    release_options
}

/// Runs one release-pull-request mode release against the mock server.
fn run(server: &ServerGuard, repo_root: &Path, dry_run: bool) -> ReleaseReport {
    publisher(server).release(&create_pr_options(repo_root, dry_run)).expect("release report")
}

/// Run 1 of the cycle: the merged 0.2.3 is tagged on the existing head.
fn tag_the_merged_release(repo_root: &Path) {
    let mut server = Server::new();
    let _state = mock_merged_release_state(&mut server, 2);
    let mut forbidden = mock_no_pull_request_lookups(&mut server);
    forbidden.extend(mock_no_commit_or_branch_writes(&mut server));
    let publish = mock_tag_and_release_v023(&mut server);

    let report = run(&server, repo_root, false);

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.current_version, "0.2.3");
    assert_eq!(report.next_version.as_deref(), Some("0.2.3"), "must not bump past 0.2.3");
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.commit_sha.as_deref(), Some("basecommitsha"));
    assert_eq!(report.pull_request_number, None);
    assert_eq!(report.release_branch, None);
    assert_all(&forbidden);
    assert_all(&publish);
}

/// Run 2 of the cycle: v0.2.3 exists and only tooling commits followed it.
fn run_after_the_tag(repo_root: &Path) {
    let mut server = Server::new();
    let _range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", CI_ONLY);
    let mut forbidden = mock_no_writes(&mut server);
    forbidden.extend(mock_no_pull_request_lookups(&mut server));

    let report = run(&server, repo_root, false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedNoReleasableChanges);
    assert_eq!(report.next_version, None);
    assert_eq!(report.tag, None);
    assert_eq!(report.pull_request_number, None);
    assert_eq!(report.commits_analyzed, 1);
    assert_all(&forbidden);
}

/// The full cycle: tag the merged release once, then do nothing.
#[test]
fn merged_release_pull_request_is_tagged_once_and_the_next_run_is_a_no_op() {
    let temp_dir = write_fixture_repo();
    tag_the_merged_release(temp_dir.path());
    run_after_the_tag(temp_dir.path());
}

#[test]
fn breaking_commit_after_the_release_pull_request_opens_a_corrected_proposal() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V022, "v0.2.2", BREAKING_AFTER_RELEASE);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let build = mock_build_chain(&mut server);
    let pull_request = mock_open_release_pull_request(&mut server, "1.0.0");
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    assert_eq!(report.pull_request_number, Some(88));
    tag_missing.assert();
    assert_all(&range);
    assert_all(&build);
    assert_all(&pull_request);
    assert_all(&no_tagging);
}

/// 0.2.3 was merged with a dated section and never tagged, and a breaking commit
/// makes 1.0.0 of it. Expects the changelog `corrected` from the one at the base.
fn assert_corrected_changelog(base: &str, corrected: &str) {
    let temp_dir = write_fixture_repo();
    fs::write(temp_dir.path().join("CHANGELOG.md"), "stale").expect("write changelog");
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V022, "v0.2.2", BREAKING_AFTER_RELEASE);
    let _tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let _build = mock_build_chain(&mut server);
    let _pull_request = mock_open_release_pull_request(&mut server, "1.0.0");
    let tree = r#"{"tree":[{"path":"CHANGELOG.md","mode":"100644","type":"blob","sha":"basechangelog"}],"truncated":false}"#;
    let _source =
        [("git/trees/basecommitsha?recursive=1", tree), ("git/blobs/basechangelog", base)].map(
            |(path, body)| {
                let path = format!("/repos/acme/demo/{path}");
                server.mock("GET", path.as_str()).with_status(200).with_body(body).create()
            },
        );
    let corrected = corrected.replace("TODAY", &changelog::today());
    let changelog = server
        .mock("POST", "/repos/acme/demo/git/blobs")
        .match_body(Matcher::PartialJson(serde_json::json!({"content": corrected})))
        .with_status(201)
        .with_body(r#"{"sha":"blobsha"}"#)
        .create();
    let mut options = create_pr_options(temp_dir.path(), false);
    options.changelog_file = Some("CHANGELOG.md".into());

    let report = publisher(&server).release(&options).expect("corrected proposal");

    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    changelog.assert();
}

#[test]
fn a_corrected_proposal_takes_over_the_entries_of_the_untagged_version() {
    assert_corrected_changelog(
        "## [Unreleased]\n\n- Breaking.\n\n## [2.0.0] - Planned\n\n- Future API.\n\n## [0.2.3] - 2026-12-30\n\n- A fix.\n\n[Unreleased]: https://example.com/compare/v0.2.3...HEAD\n[0.2.3]: https://example.com/compare/v0.2.2...v0.2.3\n",
        "## [Unreleased]\n\n## [1.0.0] - TODAY\n\n- Breaking.\n\n- A fix.\n\n## [2.0.0] - Planned\n\n- Future API.\n\n[Unreleased]: https://example.com/compare/v1.0.0...HEAD\n[1.0.0]: https://example.com/compare/v0.2.2...v1.0.0\n",
    );
}

/// The section of 0.2.3 is the one this tool wrote, and nobody added an entry.
#[test]
fn a_corrected_proposal_lists_the_commits_of_the_whole_range_again() {
    let fix = CommitInfo {
        sha: String::from("fixbbbbbbbb"),
        message: String::from("fix(testkit): stop log capture racing"),
        is_merge: false,
    };
    let notes =
        conventional::release_notes("v0.2.3", &conventional::classify_commits(&[fix]), false);
    let (_, entries) = notes.split_once('\n').expect("a title and entries");
    for source in [
        "## [Unreleased]\n",
        "## [Unreleased]\n\n## [0.2.3] - TBD\n\n### Fixed\n\n<!-- entries go here -->\n",
    ] {
        let old = changelog::Release {
            version: "0.2.3",
            date: "2026-12-30",
            notes: entries,
            tag_prefix: "v",
            last_tag: Some("v0.2.2"),
        };
        let base = changelog::date_release(source, &old);
        assert!(base.contains("- fix(testkit): stop log capture racing (fixbbbb)"), "{base}");
        assert_corrected_changelog(
            &base,
            "## [Unreleased]\n\n## [1.0.0] - TODAY\n\n### Breaking Changes\n- feat(api)!: remove the legacy endpoint (breakin)\n\n### Bug Fixes\n- fix(testkit): stop log capture racing (fixbbbb)\n",
        );
    }
}

#[test]
fn breaking_merge_requires_a_corrected_proposal_before_tagging() {
    let temp_dir = write_fixture_repo();
    propose_breaking_merge_correction(temp_dir.path());
    tag_reviewed_merge_correction(temp_dir.path());
}

fn propose_breaking_merge_correction(repo: &Path) {
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V022, "v0.2.2", &breaking_merge_range(None));
    let merge = mock_breaking_pr_merge(&mut server, "feat(api)!: replace the endpoint");
    // The historical wrapper has its PR title even after the default switches.
    let current_default = mock_unused_merge_default(&mut server, "PR_BODY");
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let build = mock_build_chain(&mut server);
    let pull_request = mock_open_release_pull_request(&mut server, "1.0.0");
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, repo, false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    assert_eq!(report.pull_request_number, Some(88));
    assert_all(&range);
    assert_all(&build);
    assert_all(&pull_request);
    assert_all(&no_tagging);
    assert_all(&[merge, current_default]);
    tag_missing.assert();
}

fn tag_reviewed_merge_correction(repo: &Path) {
    const REVIEWED_HEAD: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    fs::write(repo.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"1.0.0\"\n")
        .expect("write adopted release version");
    let mut server = Server::new();
    let head = mock_head_ref(&mut server, REVIEWED_HEAD, 2);
    let tags = mock_tags(&mut server, TAGS_V022);
    let comparison = server
        .mock(
            "GET",
            format!("/repos/acme/demo/compare/v0.2.2...{REVIEWED_HEAD}?per_page=100&page=1")
                .as_str(),
        )
        .with_status(200)
        .with_body(breaking_merge_range(Some(REVIEWED_HEAD)))
        .create();
    let merge = mock_breaking_pr_merge(&mut server, "feat(api)!: replace the endpoint");
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let publication = mock_reviewed_correction_tag(&mut server, REVIEWED_HEAD);
    let no_branch_writes = mock_no_commit_or_branch_writes(&mut server);

    let report = publisher(&server)
        .release_at_head(&create_pr_options(repo, false), REVIEWED_HEAD)
        .expect("release the reviewed correction");

    assert_eq!(report.outcome, ReleaseOutcome::Released);
    assert_eq!(report.tag.as_deref(), Some("v1.0.0"));
    assert_all(&[head, tags, comparison, tag_missing]);
    merge.assert();
    assert_all(&publication);
    assert_all(&no_branch_writes);
}

fn mock_reviewed_correction_tag(server: &mut ServerGuard, head: &str) -> [Mock; 3] {
    let tag = mock_once(
        server,
        "POST",
        "/repos/acme/demo/git/tags",
        &[r#""tag":"v1\.0\.0""#, &format!(r#""object":"{head}""#)],
        r#"{"sha":"tagobjectsha"}"#,
    );
    let tag_ref = mock_once(
        server,
        "POST",
        "/repos/acme/demo/git/refs",
        &[r#""ref":"refs/tags/v1\.0\.0""#],
        r#"{"ref":"refs/tags/v1.0.0"}"#,
    );
    let release = mock_once(
        server,
        "POST",
        "/repos/acme/demo/releases",
        &[r#""tag_name":"v1\.0\.0""#, "### Breaking Changes"],
        r#"{"html_url":"https://github.com/acme/demo/releases/tag/v1.0.0"}"#,
    );
    [tag, tag_ref, release]
}

#[test]
fn a_historical_pr_body_is_not_a_title_after_the_default_changes() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 1, TAGS_V022, "v0.2.2", &breaking_merge_range(None));
    let merge = mock_breaking_pr_merge(&mut server, "docs: describe the endpoint migration");
    let current_default = mock_unused_merge_default(&mut server, "PR_TITLE");
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let report = run(&server, temp_dir.path(), true);

    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(
        report.action,
        Some(crate::ReleaseAction::TagManifestVersion { branch: "main".into() })
    );
    assert_all(&[merge, current_default, tag_missing]);
    assert_all(&range);
    assert_all(&no_writes);
}

#[test]
fn incomplete_release_range_blocks_tagging_the_manifest_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range =
        mock_range(&mut server, 1, TAGS_V022, "v0.2.2", r#"{"total_commits":1,"commits":[]}"#);
    let no_writes = mock_no_writes(&mut server);

    let error = publisher(&server)
        .release(&create_pr_options(temp_dir.path(), false))
        .expect_err("an incomplete comparison cannot establish the required version");

    assert!(error.to_string().contains("incomplete commit range"), "{error}");
    assert_all(&range);
    assert_all(&no_writes);
}

#[test]
fn pre_v1_opt_in_tags_a_reviewed_minor_covering_a_breaking_change() {
    let temp_dir = write_fixture_repo();
    fs::write(
        temp_dir.path().join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.3.0\"\n",
    )
    .expect("write reviewed manifest");
    let mut server = Server::new();
    let range = mock_range(&mut server, 1, TAGS_V022, "v0.2.2", BREAKING_AFTER_RELEASE);
    let tag_missing = mock_tag_lookup(&mut server, "v0.3.0", 404, NOT_FOUND);
    let no_writes = mock_no_writes(&mut server);

    let report = publisher(&server)
        .with_pre_v1_breaking_minor(true)
        .release(&create_pr_options(temp_dir.path(), true))
        .expect("reviewed minor is sufficient");

    assert_eq!(report.next_version.as_deref(), Some("0.3.0"));
    assert_eq!(
        report.action,
        Some(crate::ReleaseAction::TagManifestVersion { branch: "main".into() })
    );
    tag_missing.assert();
    assert_all(&range);
    assert_all(&no_writes);
}

#[test]
fn pre_v1_opt_in_uses_minor_for_auto_and_preserves_an_explicit_major() {
    for (forced, version) in [(None, "0.3.0"), (Some(BumpLevel::Major), "1.0.0")] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", BREAKING_AFTER_RELEASE);
        let tag_missing = mock_tag_lookup(&mut server, &format!("v{version}"), 404, NOT_FOUND);
        let branch = mock_missing_release_branch(&mut server);
        let no_writes = mock_no_writes(&mut server);
        let mut release_options = create_pr_options(temp_dir.path(), true);
        release_options.bump = forced;

        let report = publisher(&server)
            .with_pre_v1_breaking_minor(true)
            .release(&release_options)
            .expect("release proposal");

        assert_eq!(report.next_version.as_deref(), Some(version));
        tag_missing.assert();
        branch.assert();
        assert_all(&range);
        assert_all(&no_writes);
    }
}

/// The commit the release branch holds, read to see whether it already proposes
/// the same files on the same base.
fn mock_proposal_commit(server: &mut ServerGuard, sha: &str, tree: &str, parent: &str) -> Mock {
    server
        .mock("GET", format!("/repos/acme/demo/git/commits/{sha}").as_str())
        .with_status(200)
        .with_body(format!(
            r#"{{"sha":"{sha}","message":"chore: release v0.2.4\n","tree":{{"sha":"{tree}"}},"parents":[{{"sha":"{parent}"}},{{"sha":"earliersha"}}]}}"#
        ))
        .create()
}

fn mock_open_major_proposal(server: &mut ServerGuard, pull_lookups: usize) -> Vec<Mock> {
    vec![
        server
            .mock("GET", "/repos/acme/demo/git/ref/heads/automation/release")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"proposalsha"}}"#)
            .create(),
        server
            .mock("GET", FIND_RELEASE_PR)
            .expect(pull_lookups)
            .with_status(200)
            .with_body(r#"[{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}]"#)
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/trees/proposalsha?recursive=1")
            .with_status(200)
            .with_body(r#"{"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"oldmanifestsha"}],"truncated":false}"#)
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/blobs/oldmanifestsha")
            .match_header("accept", "application/vnd.github.raw+json")
            .with_status(200)
            .with_body("[package]\nname = \"demo\"\nversion = \"1.0.0\"\n")
            .create(),
    ]
}

#[test]
fn auto_refresh_preserves_the_open_manual_major_and_protects_concurrent_updates() {
    for (branch_update_status, expected) in
        [(200, ReleaseOutcome::PullRequestUpdated), (422, ReleaseOutcome::SkippedRace)]
    {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
        let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
        let expected_success = branch_update_status == 200;
        let mut proposal =
            mock_open_major_proposal(&mut server, if expected_success { 2 } else { 1 });
        proposal.push(mock_proposal_commit(
            &mut server,
            "proposalsha",
            "oldtreesha",
            "basecommitsha",
        ));
        let build = mock_build_chain_with_parents(
            &mut server,
            Matcher::PartialJsonString(
                r#"{"message":"chore: release v1.0.0","parents":["basecommitsha","proposalsha"]}"#
                    .into(),
            ),
        );
        let branch = server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/automation/release")
            .match_body(Matcher::JsonString(r#"{"sha":"newcommitsha","force":false}"#.into()))
            .with_status(branch_update_status)
            .with_body(if expected_success { "{}" } else { "Update is not a fast forward" })
            .create();
        let pull_request = server
            .mock("PATCH", "/repos/acme/demo/pulls/88")
            .expect(usize::from(expected_success))
            .match_body(Matcher::PartialJsonString(r#"{"title":"chore(release): v1.0.0"}"#.into()))
            .with_status(200)
            .with_body(r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#)
            .create();
        let no_tagging = mock_no_tagging(&mut server);

        let report = run(&server, temp_dir.path(), false);

        assert_eq!(report.outcome, expected);
        assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
        assert_eq!(report.pull_request_number, expected_success.then_some(88));
        tag_missing.assert();
        branch.assert();
        pull_request.assert();
        assert_all(&range);
        assert_all(&proposal);
        assert_all(&build);
        assert_all(&no_tagging);
    }
}

/// Preview the next version for `range` with a patch minimum and no open proposal.
fn preview_with_patch_minimum(range: &str, forced: Option<BumpLevel>) -> ReleaseReport {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", range);
    let _tags = ["v0.2.4", "v0.3.0", "v1.0.0"].map(|tag| {
        server
            .mock("GET", &*format!("/repos/acme/demo/git/ref/tags/{tag}"))
            .with_status(404)
            .create()
    });
    let _branch = mock_missing_release_branch(&mut server);
    let no_writes = mock_no_writes(&mut server);
    let mut release_options = create_pr_options(temp_dir.path(), true);
    release_options.bump = forced;
    let report = publisher(&server)
        .with_minimum_bump(Some(BumpLevel::Patch))
        .release(&release_options)
        .expect("release preview");
    assert_all(&no_writes);
    report
}

#[test]
fn minimum_bump_raises_only_an_inferred_bump_below_it() {
    for (range, forced, version) in [
        (CI_ONLY, None, "0.2.4"),
        (NEXT_FIX, None, "0.2.4"),
        (BREAKING_AFTER_RELEASE, None, "1.0.0"),
        (CI_ONLY, Some(BumpLevel::Minor), "0.3.0"),
    ] {
        let report = preview_with_patch_minimum(range, forced);
        assert_eq!(report.next_version.as_deref(), Some(version));
    }
}

/// Someone can choose a higher version after the caller computed its minimum.
/// The proposal is read when publishing, so that version still wins.
#[test]
fn minimum_bump_keeps_a_higher_version_in_the_open_proposal() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", CI_ONLY);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let proposal = mock_open_major_proposal(&mut server, 1);
    let no_writes = mock_no_writes(&mut server);

    let report = publisher(&server)
        .with_minimum_bump(Some(BumpLevel::Patch))
        .release(&create_pr_options(temp_dir.path(), true))
        .expect("release preview");

    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    tag_missing.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&no_writes);
}

/// The merged release pull request is tagged as it is, not bumped again.
#[test]
fn minimum_bump_does_not_move_a_merged_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 1, TAGS_V022, "v0.2.2", CI_ONLY);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.3", 404, NOT_FOUND);

    let report = publisher(&server)
        .with_minimum_bump(Some(BumpLevel::Patch))
        .release(&create_pr_options(temp_dir.path(), true))
        .expect("release preview");

    assert_eq!(report.next_version.as_deref(), Some("0.2.3"));
    assert_eq!(
        report.action,
        Some(crate::ReleaseAction::TagManifestVersion { branch: "main".into() })
    );
    tag_missing.assert();
    assert_all(&range);
}

/// A second run for the same head (the CI and Security completions each start
/// one) finds the tag the first run created via the latest-tag listing and
/// treats the manifest as released.
#[test]
fn rerun_after_the_merged_release_is_tagged_skips_instead_of_retagging() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", EMPTY_RANGE);
    let no_writes = mock_no_writes(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedNoReleasableChanges);
    assert_eq!(report.commits_analyzed, 0);
    assert_all(&no_writes);
}

/// The tag listing has not caught up with a v0.2.3 made by hand (or by a
/// concurrent run) moments earlier, so the manifest still looks unreleased.
/// The direct tag lookup must stop the run: no retag, and no pull request for
/// 0.2.4.
#[test]
fn tagging_skips_when_the_merged_version_was_tagged_by_hand() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 1, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
    let _tag_exists = mock_tag_lookup(
        &mut server,
        "v0.2.3",
        200,
        r#"{"ref":"refs/tags/v0.2.3","object":{"sha":"handmadesha"}}"#,
    );
    let no_writes = mock_no_writes(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedTagExists);
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.pull_request_number, None);
    assert_all(&no_writes);
}

/// Once the merged release is tagged, the next fix starts a fresh cycle with a
/// release pull request for 0.2.4 and no tag.
#[test]
fn a_fix_after_the_tagged_release_opens_the_next_release_pull_request() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _build = mock_build_chain(&mut server);
    let pull_request = mock_open_release_pull_request(&mut server, "0.2.4");
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
    assert_eq!(report.pull_request_number, Some(88));
    assert_eq!(report.release_url, None);
    assert_all(&pull_request);
    assert_all(&no_tagging);
}

/// A dry run of run 1 reports v0.2.3 without tagging or touching a branch.
#[test]
fn dry_run_of_the_merged_release_reports_the_tag_without_writing() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _state = mock_merged_release_state(&mut server, 1);
    let mut forbidden = mock_no_writes(&mut server);
    forbidden.extend(mock_no_pull_request_lookups(&mut server));

    let report = run(&server, temp_dir.path(), true);

    assert_eq!(report.outcome, ReleaseOutcome::DryRun);
    assert_eq!(report.next_version.as_deref(), Some("0.2.3"));
    assert_eq!(report.tag.as_deref(), Some("v0.2.3"));
    assert_eq!(report.commit_sha, None);
    assert_eq!(report.files_updated, [] as [std::path::PathBuf; 0]);
    assert!(report.notes.as_deref().is_some_and(|notes| notes.contains("### Bug Fixes")));
    assert_all(&forbidden);
}

/// A dry run of the pull-request step reports v0.2.4 and the files it would
/// rewrite, without refreshing the release branch or opening a pull request.
#[test]
fn dry_run_of_a_release_pull_request_reports_the_bump_without_writing() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 1, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let branch = mock_missing_release_branch(&mut server);
    let mut forbidden = mock_no_writes(&mut server);
    forbidden.extend(mock_never(&mut server, &[("GET", FIND_RELEASE_PR)]));

    let report = run(&server, temp_dir.path(), true);

    assert_eq!(report.outcome, ReleaseOutcome::DryRun);
    assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
    assert_eq!(report.tag.as_deref(), Some("v0.2.4"));
    assert_eq!(report.pull_request_number, None);
    assert_eq!(report.release_branch, None);
    assert_eq!(report.files_updated.len(), 1);
    branch.assert();
    assert_all(&forbidden);
}

/// An open 0.2.4 proposal on `automation/release` whose pull request records
/// `recorded_base` as its base.
fn mock_open_proposal_with_base(
    server: &mut ServerGuard,
    number: u64,
    recorded_base: &str,
) -> Vec<Mock> {
    vec![
        mock_proposal_commit(server, "proposalsha", "oldtreesha", recorded_base),
        server
            .mock("GET", "/repos/acme/demo/git/ref/heads/automation/release")
            .expect(1)
            .with_status(200)
            .with_body(r#"{"object":{"sha":"proposalsha"}}"#)
            .create(),
        server
            .mock("GET", FIND_RELEASE_PR)
            .expect(2)
            .with_status(200)
            .with_body(format!(
                r#"[{{"number":{number},"html_url":"https://github.com/acme/demo/pull/{number}","base":{{"sha":"{recorded_base}"}}}}]"#
            ))
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/trees/proposalsha?recursive=1")
            .with_status(200)
            .with_body(r#"{"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"oldmanifestsha"}],"truncated":false}"#)
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/blobs/oldmanifestsha")
            .match_header("accept", "application/vnd.github.raw+json")
            .with_status(200)
            .with_body("[package]\nname = \"demo\"\nversion = \"0.2.4\"\n")
            .create(),
        server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/automation/release")
            .match_body(Matcher::JsonString(r#"{"sha":"newcommitsha","force":false}"#.into()))
            .with_status(200)
            .with_body("{}")
            .create(),
    ]
}

/// A proposal opened on the current base is refreshed in place, so its
/// approvals stay valid.
#[test]
fn refresh_keeps_a_release_pull_request_opened_on_the_current_base() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let proposal = mock_open_proposal_with_base(&mut server, 88, "basecommitsha");
    let build = mock_build_chain(&mut server);
    let update = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(Matcher::PartialJsonString(r#"{"title":"chore(release): v0.2.4"}"#.into()))
        .with_status(200)
        .with_body(r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#)
        .create();
    let mut forbidden = mock_never(&mut server, &[("POST", "/repos/acme/demo/pulls")]);
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestUpdated);
    assert_eq!(report.pull_request_number, Some(88));
    tag_missing.assert();
    update.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&build);
    assert_all(&forbidden);
}

/// CI and Security can both start a run for the same commit. The second one finds
/// its own proposal and keeps the commit, so approvals and checks stay valid. An
/// equal tree on another base is not the same proposal, nor is one with another
/// commit message.
#[test]
fn refresh_keeps_an_equal_proposal_commit_on_the_same_base() {
    for (parent, message, kept) in [
        ("basecommitsha", "chore: release v{version}", true),
        ("olderbasesha", "chore: release v{version}", false),
        ("basecommitsha", "chore: publish v{version}", false),
    ] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
        let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
        let mut proposal = mock_open_proposal_with_base(&mut server, 88, "basecommitsha");
        proposal.remove(0).remove();
        let equal = mock_proposal_commit(&mut server, "proposalsha", "treesha", parent);
        let advance = proposal.pop().expect("branch update");
        let build = mock_build_chain(&mut server);
        let commit = build.last().expect("commit creation");
        // Nothing moves the branch, so the run checks that it is still there.
        let recheck = mock_release_branch_recheck(&mut server, "proposalsha");
        let update = server
            .mock("PATCH", "/repos/acme/demo/pulls/88")
            .with_status(200)
            .with_body(r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88"}"#)
            .create();

        let mut options = create_pr_options(temp_dir.path(), false);
        options.commit_message = message.to_owned();
        let report = publisher(&server).release(&options).expect("release report");

        assert_eq!(report.outcome, ReleaseOutcome::PullRequestUpdated);
        let expected = if kept { "proposalsha" } else { "newcommitsha" };
        assert_eq!(report.commit_sha.as_deref(), Some(expected));
        assert_eq!(recheck.matched(), kept);
        assert_eq!(commit.matched(), !kept);
        assert_eq!(advance.matched(), !kept);
        equal.assert();
        update.assert();
    }
}

/// The branch moved on between the two reads, so a newer run owns the proposal.
#[test]
fn an_equal_proposal_that_a_newer_run_replaced_is_left_alone() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let mut proposal = mock_open_proposal_with_base(&mut server, 88, "basecommitsha");
    proposal.remove(0).remove();
    let _equal = mock_proposal_commit(&mut server, "proposalsha", "treesha", "basecommitsha");
    let _build = mock_build_chain(&mut server);
    let recheck = mock_release_branch_recheck(&mut server, "newerproposalsha");
    let update = server.mock("PATCH", "/repos/acme/demo/pulls/88").expect(0).create();

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    recheck.assert();
    update.assert();
}

/// GitHub keeps the base a pull request was opened on, and its stale-review
/// rule dismisses every approval once the base branch moves past it. Each
/// refresh after `main` moves therefore closes the open proposal and opens a
/// replacement on the current base, so repeated moves leave exactly one open
/// release pull request.
#[test]
fn refresh_replaces_a_release_pull_request_whose_base_main_moved_past() {
    for (open, replacement) in [(88_u64, 89_u64), (89, 90)] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
        let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
        let proposal = mock_open_proposal_with_base(&mut server, open, "olderbasesha");
        let branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
        let build = mock_build_chain_with_parents(
            &mut server,
            Matcher::PartialJsonString(r#"{"parents":["basecommitsha","proposalsha"]}"#.into()),
        );
        let close = server
            .mock("PATCH", format!("/repos/acme/demo/pulls/{open}").as_str())
            .match_body(closes_with_replacement_marker())
            .with_status(200)
            .with_body(format!(
                r#"{{"number":{open},"html_url":"https://github.com/acme/demo/pull/{open}","closed_at":"{REPLACEMENT_CLOSED_AT}"}}"#
            ))
            .create();
        let stamp = mock_replacement_stamp(&mut server, open);
        let create = server
            .mock("POST", "/repos/acme/demo/pulls")
            .match_body(Matcher::AllOf(vec![
                Matcher::Regex(r#""title":"chore\(release\): v0\.2\.4""#.into()),
                Matcher::Regex(format!("Replaces #{open} because `main` moved")),
                Matcher::Regex(r#""head":"automation/release".*"base":"main""#.into()),
            ]))
            .expect(1)
            .with_status(201)
            .with_body(format!(
                r#"{{"number":{replacement},"html_url":"https://github.com/acme/demo/pull/{replacement}"}}"#
            ))
            .create();
        let no_tagging = mock_no_tagging(&mut server);

        let report = run(&server, temp_dir.path(), false);

        assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
        assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
        assert_eq!(report.pull_request_number, Some(replacement));
        tag_missing.assert();
        branch_recheck.assert();
        close.assert();
        assert_all(&stamp);
        create.assert();
        assert_all(&range);
        assert_all(&proposal);
        assert_all(&build);
        assert_all(&no_tagging);
    }
}

/// The release branch head read again just before a stale proposal is
/// replaced.
fn mock_release_branch_recheck(server: &mut ServerGuard, sha: &str) -> Mock {
    server
        .mock("GET", "/repos/acme/demo/git/ref/heads/automation/release")
        .expect(1)
        .with_status(200)
        .with_body(format!(r#"{{"object":{{"sha":"{sha}"}}}}"#))
        .create()
}

/// A run that analyzed an older base must not close the proposal an
/// overlapping, newer run opened after advancing the branch past this run's
/// commit.
#[test]
fn refresh_leaves_a_newer_runs_replacement_alone() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let proposal = mock_open_proposal_with_base(&mut server, 89, "newerbasesha");
    let branch_recheck = mock_release_branch_recheck(&mut server, "newerruncommitsha");
    let build = mock_build_chain(&mut server);
    let mut forbidden = mock_never(
        &mut server,
        &[("PATCH", "/repos/acme/demo/pulls/89"), ("POST", "/repos/acme/demo/pulls")],
    );
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    assert_eq!(report.pull_request_number, None);
    tag_missing.assert();
    branch_recheck.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&build);
    assert_all(&forbidden);
}

/// If the replacement cannot be opened, the closed proposal is reopened so the
/// next run still finds it and keeps the version selected there.
#[test]
fn refresh_reopens_the_proposal_when_its_replacement_cannot_be_opened() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let stamp = mock_replacement_stamp(&mut server, 88);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .expect(1)
        .with_status(422)
        .with_body(r#"{"message":"Validation Failed"}"#)
        .create();
    let no_newer_proposal =
        server.mock("GET", FIND_RELEASE_PR).expect(1).with_status(200).with_body("[]").create();
    let reopen = mock_reopen_without_marker(&mut server, 88);
    let _no_tagging = mock_no_tagging(&mut server);

    let error = publisher(&server)
        .release(&create_pr_options(temp_dir.path(), false))
        .expect_err("replacement failure is reported");

    assert!(
        format!("{error:#}")
            .contains("could not open a replacement for release pull request #88; reopened it"),
        "unexpected error: {error:#}"
    );
    close.assert();
    assert_all(&stamp);
    create.assert();
    no_newer_proposal.assert();
    assert_all(&reopen);
}

/// A maintainer reopens the stale proposal after the replacing run read who
/// closed it and before the run stamps the marker. The stamp changes only the
/// body, so the proposal stays open, and the run then finds it open and steps
/// back instead of closing it again or opening a second proposal.
#[test]
fn the_stamp_leaves_a_proposal_reopened_meanwhile_open() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let stamp = mock_replacement_stamp(&mut server, 88);
    let state_changes = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_request(|request| {
            let body = String::from_utf8_lossy(request.body().unwrap_or(&Vec::new())).into_owned();
            body.contains(r#""state":"open""#)
                || (body.contains(r#""state":"closed""#) && body.contains(" by release-app[bot]"))
        })
        .expect(0)
        .create();
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .expect(1)
        .with_status(422)
        .with_body(r#"{"message":"A pull request already exists for acme:automation/release."}"#)
        .create();
    let reopened_proposal = server
        .mock("GET", FIND_RELEASE_PR)
        .expect(1)
        .with_status(200)
        .with_body(
            r#"[{"number":88,"html_url":"https://github.com/acme/demo/pull/88","base":{"sha":"olderbasesha"}}]"#,
        )
        .create();
    let _no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    assert_eq!(report.pull_request_number, None);
    close.assert();
    assert_all(&stamp);
    state_changes.assert();
    create.assert();
    reopened_proposal.assert();
}

/// A maintainer reopens the stale proposal and closes it again after the
/// replacing run closed it and before the run reads who closed it. That later
/// closure is the maintainer's, so the run does not stamp it as its own, and
/// it stops before replacing the proposal the maintainer closed.
#[test]
fn a_closure_made_after_the_replacing_close_stops_the_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let later_closure =
        mock_closed_by_at(&mut server, "another-maintainer", "2026-12-25T10:05:00Z");
    let stamp = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_request(|request| {
            String::from_utf8_lossy(request.body().unwrap_or(&Vec::new()))
                .contains(" by another-maintainer at ")
        })
        .expect(0)
        .create();
    let create = server.mock("POST", "/repos/acme/demo/pulls").expect(0).create();
    let reopen = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(Matcher::PartialJsonString(r#"{"state":"open"}"#.into()))
        .expect(0)
        .create();
    let _no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    // The later closure is someone else's decision: the run stops without
    // stamping, replacing or reopening the proposal.
    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    assert_eq!(report.pull_request_number, None);
    close.assert();
    later_closure.assert();
    stamp.assert();
    create.assert();
    reopen.assert();
}

/// A maintainer reopens the stale proposal after the replacing run closed it
/// and before the run reads who closed it. GitHub then shows no closure, so the
/// run leaves the reopened proposal as it is and opens no replacement.
#[test]
fn a_reopen_after_the_replacing_close_stops_the_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let reopened = server
        .mock("GET", "/repos/acme/demo/issues/88")
        .expect(1)
        .with_status(200)
        .with_body(format!(
            r#"{{"user":{{"login":"{RELEASE_ACCOUNT}","type":"User"}},"closed_by":null,"closed_at":null}}"#
        ))
        .create();
    let writes = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_request(|request| {
            !String::from_utf8_lossy(request.body().unwrap_or(&Vec::new()))
                .contains("Replaced by a pull request opened from the current")
        })
        .expect(0)
        .create();
    let create = server.mock("POST", "/repos/acme/demo/pulls").expect(0).create();
    let _no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    close.assert();
    reopened.assert();
    writes.assert();
    create.assert();
}

/// When the closure can't be read, nothing shows that anyone else acted, so
/// the run still opens the replacement and leaves the marker unstamped.
#[test]
fn an_unreadable_closure_still_opens_the_replacement() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let unreadable = server
        .mock("GET", "/repos/acme/demo/issues/88")
        .expect_at_least(1)
        .with_status(500)
        .with_body(r#"{"message":"Server Error"}"#)
        .create();
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    let _no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.pull_request_number, Some(89));
    close.assert();
    unreadable.assert();
    create.assert();
}

/// Matches the request that closes a stale proposal: it closes the pull
/// request and names the proposal commit that is still pending.
fn closes_with_replacement_marker() -> Matcher {
    Matcher::AllOf(vec![
        Matcher::PartialJsonString(r#"{"state":"closed"}"#.into()),
        Matcher::Regex("<!-- automated-release-replacing: newcommitsha -->".into()),
    ])
}

/// The close of pull request 88 as GitHub answers it, at the replacing run's
/// closure.
const CLOSED_88_AT_REPLACEMENT: &str = r#"{"number":88,"html_url":"https://github.com/acme/demo/pull/88","closed_at":"2026-12-25T10:00:00Z"}"#;

/// The release app that replaces stale proposals in these tests.
const REPLACING_APP: &str = "release-app[bot]";

/// After closing pull request `number`, the replacing run reads who closed it
/// and names that account in the marker. The stamp changes only the body.
fn mock_replacement_stamp(server: &mut ServerGuard, number: u64) -> Vec<Mock> {
    vec![
        server
            .mock("GET", format!("/repos/acme/demo/issues/{number}").as_str())
            .expect(1)
            .with_status(200)
            .with_body(format!(
                r#"{{"user":{{"login":"{RELEASE_ACCOUNT}"}},"closed_by":{{"login":"{REPLACING_APP}"}},"closed_at":"{REPLACEMENT_CLOSED_AT}"}}"#
            ))
            .create(),
        server
            .mock("PATCH", format!("/repos/acme/demo/pulls/{number}").as_str())
            .match_request(is_stamp_without_state_change)
            .expect(1)
            .with_status(200)
            .with_body(format!(
                r#"{{"number":{number},"html_url":"https://github.com/acme/demo/pull/{number}"}}"#
            ))
            .create(),
    ]
}

/// A body-only update that stamps the marker. It sends no state, so a
/// proposal reopened since the closure was read stays open.
fn is_stamp_without_state_change(request: &mockito::Request) -> bool {
    let body = String::from_utf8_lossy(request.body().unwrap_or(&Vec::new())).into_owned();
    !body.contains(r#""state""#)
        && body.contains(
            "<!-- automated-release-replacing: newcommitsha by release-app[bot] at 2026-12-25T10:00:00Z -->",
        )
}

/// The issue events of pull request 88, with or without a reopen.
fn mock_reopened(server: &mut ServerGuard, reopened: bool) -> Mock {
    let events = if reopened {
        r#"[{"event":"closed"},{"event":"reopened"},{"event":"closed"}]"#
    } else {
        r#"[{"event":"labeled"},{"event":"closed"}]"#
    };
    server
        .mock("GET", "/repos/acme/demo/issues/88/events?per_page=100&page=1")
        .expect(1)
        .with_status(200)
        .with_body(events)
        .create()
}

const FIND_CLOSED_RELEASE_PR: &str = "/repos/acme/demo/pulls?state=closed&head=acme%3Aautomation%2Frelease&base=main&sort=updated&direction=desc&per_page=20&page=1";

/// One closed release pull request as the list endpoint returns it.
fn closed_pull_request_json(number: u64, body: &str, closed_at: &str) -> String {
    format!(
        r#"{{"number":{number},"body":"{}","merged_at":null,"closed_at":"{closed_at}"}}"#,
        body.replace('\n', "\\n")
    )
}

/// The release token's account, which opened pull request 88. It is a
/// person's account, as with a personal access token.
const RELEASE_ACCOUNT: &str = "release-maintainer";

/// The time of the replacing run's closure in the stamped markers below.
const REPLACEMENT_CLOSED_AT: &str = "2026-12-25T10:00:00Z";

/// Who closed pull request 88 most recently, at the replacing run's closure.
fn mock_closed_by(server: &mut ServerGuard, closer: &str) -> Mock {
    mock_closed_by_at(server, closer, REPLACEMENT_CLOSED_AT)
}

/// Who closed pull request 88 most recently, and when.
fn mock_closed_by_at(server: &mut ServerGuard, closer: &str, closed_at: &str) -> Mock {
    server
        .mock("GET", "/repos/acme/demo/issues/88")
        .expect(1)
        .with_status(200)
        .with_body(format!(
            r#"{{"user":{{"login":"{RELEASE_ACCOUNT}","type":"User"}},"closed_by":{{"login":"{closer}","type":"User"}},"closed_at":"{closed_at}"}}"#
        ))
        .create()
}

/// The release branch holds `replacingsha`, a proposal for 1.0.0, while no
/// release pull request is open.
fn mock_proposal_without_open_pull_request(
    server: &mut ServerGuard,
    closed_body: &str,
) -> Vec<Mock> {
    let closed = closed_pull_request_json(88, closed_body, "2026-12-25T10:00:00Z");
    mock_proposal_after_closed_pull_requests(server, &format!("[{closed}]"))
}

/// As above, with the closed release pull requests listed as `closed_pulls`.
fn mock_proposal_after_closed_pull_requests(
    server: &mut ServerGuard,
    closed_pulls: &str,
) -> Vec<Mock> {
    vec![
        mock_proposal_commit(server, "replacingsha", "oldtreesha", "olderbasesha"),
        server
            .mock("GET", "/repos/acme/demo/git/ref/heads/automation/release")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"replacingsha"}}"#)
            .create(),
        server.mock("GET", FIND_RELEASE_PR).expect(2).with_status(200).with_body("[]").create(),
        server
            .mock("GET", FIND_CLOSED_RELEASE_PR)
            .expect(1)
            .with_status(200)
            .with_body(closed_pulls)
            .create(),
        server
            .mock("PATCH", "/repos/acme/demo/git/refs/heads/automation/release")
            .match_body(Matcher::JsonString(r#"{"sha":"newcommitsha","force":false}"#.into()))
            .with_status(200)
            .with_body("{}")
            .create(),
    ]
}

fn mock_major_manifest_at_replacing_commit(server: &mut ServerGuard) -> Vec<Mock> {
    vec![
        server
            .mock("GET", "/repos/acme/demo/git/trees/replacingsha?recursive=1")
            .with_status(200)
            .with_body(r#"{"tree":[{"path":"Cargo.toml","mode":"100644","type":"blob","sha":"majormanifestsha"}],"truncated":false}"#)
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/blobs/majormanifestsha")
            .match_header("accept", "application/vnd.github.raw+json")
            .with_status(200)
            .with_body("[package]\nname = \"demo\"\nversion = \"1.0.0\"\n")
            .create(),
    ]
}

/// Run B reads the release branch after run A closed the stale proposal for
/// a manually selected 1.0.0 and before A opened its replacement. The marker
/// A wrote on the closed pull request keeps 1.0.0, so B neither lowers the
/// version nor loses it if A's replacement never opens.
#[test]
fn a_run_between_close_and_create_keeps_the_selected_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha -->",
    );
    let closed_by = mock_closed_by(&mut server, RELEASE_ACCOUNT);
    let never_reopened = mock_reopened(&mut server, false);
    let manifest = mock_major_manifest_at_replacing_commit(&mut server);
    let build = mock_build_chain_with_parents(
        &mut server,
        Matcher::PartialJsonString(
            r#"{"message":"chore: release v1.0.0","parents":["basecommitsha","replacingsha"]}"#
                .into(),
        ),
    );
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v1\.0\.0""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    assert_eq!(report.pull_request_number, Some(89));
    closed_by.assert();
    never_reopened.assert();
    tag_missing.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&manifest);
    assert_all(&build);
    assert_all(&no_tagging);
}

/// A person's token opened the proposal for 1.0.0, and a release app closed
/// it with a marker it has not yet stamped, or never will because it stopped.
/// The proposal was never reopened, so the app's closure is its only one and
/// 1.0.0 is kept even though the app did not open the pull request.
#[test]
fn a_run_before_a_new_release_account_stamps_keeps_the_selected_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha -->",
    );
    let closed_by = mock_closed_by(&mut server, REPLACING_APP);
    let never_reopened = mock_reopened(&mut server, false);
    let manifest = mock_major_manifest_at_replacing_commit(&mut server);
    let build = mock_build_chain_with_parents(
        &mut server,
        Matcher::PartialJsonString(
            r#"{"message":"chore: release v1.0.0","parents":["basecommitsha","replacingsha"]}"#
                .into(),
        ),
    );
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v1\.0\.0""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    assert_eq!(report.pull_request_number, Some(89));
    closed_by.assert();
    never_reopened.assert();
    tag_missing.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&manifest);
    assert_all(&build);
    assert_all(&no_tagging);
}

/// A proposal someone closed by hand carries no replacement marker, so the
/// next run does not bring its version back.
#[test]
fn a_proposal_closed_by_hand_does_not_keep_its_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update. Closed because 1.0.0 is not ready.",
    );
    let mut forbidden =
        mock_never(&mut server, &[("GET", "/repos/acme/demo/git/trees/replacingsha?recursive=1")]);
    let build = mock_build_chain(&mut server);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v0\.2\.4""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
    tag_missing.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&build);
    assert_all(&forbidden);
}

/// Someone reopened a proposal whose replacement marker was never stamped and
/// closed it again. The latest closure may be theirs or a replacement's, and
/// nothing on the pull request says which, so the run stops instead of
/// guessing at the version.
#[test]
fn an_unstamped_marker_on_a_reopened_proposal_stops_the_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha -->",
    );
    let closed_by = mock_closed_by(&mut server, "another-maintainer");
    let reopened = mock_reopened(&mut server, true);
    let mut forbidden = mock_never(
        &mut server,
        &[
            ("GET", "/repos/acme/demo/git/trees/replacingsha?recursive=1"),
            ("POST", "/repos/acme/demo/pulls"),
        ],
    );
    forbidden.extend(mock_no_tagging(&mut server));

    let error = publisher(&server)
        .release(&create_pr_options(temp_dir.path(), false))
        .expect_err("an ambiguous recovery stops the run");

    assert!(
        format!("{error:#}").contains(
            "release pull request #88 carries an unstamped replacement marker but was reopened since"
        ),
        "unexpected error: {error:#}"
    );
    closed_by.assert();
    reopened.assert();
    assert_all(&forbidden);
}

/// Pull request 89 opened after 88 and was closed by hand, then 88 was
/// reopened and a replacement closed it with a marker. The latest closure
/// decides, not the latest pull request, so 1.0.0 is kept.
#[test]
fn the_latest_closure_decides_over_a_newer_pull_request() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let hand_closed = closed_pull_request_json(89, "Closed by hand.", "2026-12-25T09:00:00Z");
    let marked = closed_pull_request_json(
        88,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha by release-maintainer at 2026-12-25T11:00:00Z -->",
        "2026-12-25T11:00:00Z",
    );
    let proposal =
        mock_proposal_after_closed_pull_requests(&mut server, &format!("[{hand_closed},{marked}]"));
    let closed_by = mock_closed_by_at(&mut server, RELEASE_ACCOUNT, "2026-12-25T11:00:00Z");
    let manifest = mock_major_manifest_at_replacing_commit(&mut server);
    let build = mock_build_chain_with_parents(
        &mut server,
        Matcher::PartialJsonString(
            r#"{"message":"chore: release v1.0.0","parents":["basecommitsha","replacingsha"]}"#
                .into(),
        ),
    );
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v1\.0\.0""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":90,"html_url":"https://github.com/acme/demo/pull/90"}"#)
        .create();
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    tag_missing.assert();
    closed_by.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&manifest);
    assert_all(&build);
    assert_all(&no_tagging);
}

/// A person's token opened the proposal for 1.0.0. The repository then moved
/// to a release app, which closed the stale proposal, named itself in the
/// marker and stopped before opening the replacement. The app made the
/// latest closure, as its marker says, so 1.0.0 is kept.
#[test]
fn a_replacement_by_a_new_release_account_keeps_the_selected_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha by release-app[bot] at 2026-12-25T10:00:00Z -->",
    );
    let closed_by = mock_closed_by(&mut server, REPLACING_APP);
    let manifest = mock_major_manifest_at_replacing_commit(&mut server);
    let build = mock_build_chain_with_parents(
        &mut server,
        Matcher::PartialJsonString(
            r#"{"message":"chore: release v1.0.0","parents":["basecommitsha","replacingsha"]}"#
                .into(),
        ),
    );
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v1\.0\.0""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    tag_missing.assert();
    closed_by.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&manifest);
    assert_all(&build);
    assert_all(&no_tagging);
}

/// The release app closed a stale proposal and named itself in the marker.
/// The person who opened the proposal then reopened it and closed it again by
/// hand. That closure is not the app's, so the version is not kept.
#[test]
fn a_stamped_proposal_closed_again_by_its_author_does_not_keep_its_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha by release-app[bot] at 2026-12-25T10:00:00Z -->",
    );
    let closed_by = mock_closed_by(&mut server, RELEASE_ACCOUNT);
    let mut forbidden =
        mock_never(&mut server, &[("GET", "/repos/acme/demo/git/trees/replacingsha?recursive=1")]);
    let build = mock_build_chain(&mut server);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v0\.2\.4""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
    tag_missing.assert();
    closed_by.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&build);
    assert_all(&forbidden);
}

/// A person's token replaced a stale proposal and stamped its closure. The
/// same person then reopened it and closed it again by hand. The account
/// matches the stamp, but the closing time does not, so the version is not
/// kept.
#[test]
fn a_later_closure_by_the_stamped_account_does_not_keep_the_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: replacingsha by release-maintainer at 2026-12-25T10:00:00Z -->",
    );
    let closed_by = mock_closed_by_at(&mut server, RELEASE_ACCOUNT, "2026-12-25T12:30:00Z");
    let mut forbidden =
        mock_never(&mut server, &[("GET", "/repos/acme/demo/git/trees/replacingsha?recursive=1")]);
    let build = mock_build_chain(&mut server);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v0\.2\.4""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("0.2.4"));
    tag_missing.assert();
    closed_by.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&build);
    assert_all(&forbidden);
}

/// Run A closed the stale proposal, but run B opened the replacement first,
/// so A's own create is refused. A leaves B's pull request alone and does not
/// reopen the one it closed.
#[test]
fn replacement_steps_back_when_an_overlapping_run_opened_it_first() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let _tag_missing = mock_tag_lookup(&mut server, "v0.2.4", 404, NOT_FOUND);
    let _proposal = mock_open_proposal_with_base(&mut server, 88, "olderbasesha");
    let _branch_recheck = mock_release_branch_recheck(&mut server, "newcommitsha");
    let _build = mock_build_chain(&mut server);
    let close = server
        .mock("PATCH", "/repos/acme/demo/pulls/88")
        .match_body(closes_with_replacement_marker())
        .expect(1)
        .with_status(200)
        .with_body(CLOSED_88_AT_REPLACEMENT)
        .create();
    let stamp = mock_replacement_stamp(&mut server, 88);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .expect(1)
        .with_status(422)
        .with_body(r#"{"message":"A pull request already exists"}"#)
        .create();
    let newer_proposal = server
        .mock("GET", FIND_RELEASE_PR)
        .expect(1)
        .with_status(200)
        .with_body(r#"[{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}]"#)
        .create();
    let mut forbidden = mock_never(&mut server, &[("PATCH", "/repos/acme/demo/pulls/89")]);
    forbidden.extend(mock_no_tagging(&mut server));

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::SkippedRace);
    assert_eq!(report.pull_request_number, None);
    close.assert();
    assert_all(&stamp);
    create.assert();
    newer_proposal.assert();
    assert_all(&forbidden);
}

/// A recovery run kept 1.0.0 from the marker, moved the branch on, and then
/// failed to open the replacement too. The marker still names the earlier
/// proposal, which the branch head descends from, so the next run keeps
/// 1.0.0 as well.
#[test]
fn a_retry_after_a_failed_recovery_keeps_the_selected_version() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let range = mock_range(&mut server, 2, TAGS_V023_V022, "v0.2.3", NEXT_FIX);
    let tag_missing = mock_tag_lookup(&mut server, "v1.0.0", 404, NOT_FOUND);
    let proposal = mock_proposal_without_open_pull_request(
        &mut server,
        "Automated release update.\n\n<!-- automated-release-replacing: earlierproposalsha -->",
    );
    let ancestry = server
        .mock("GET", "/repos/acme/demo/compare/earlierproposalsha...replacingsha?per_page=1")
        .expect(1)
        .with_status(200)
        .with_body(r#"{"status":"ahead"}"#)
        .create();
    let closed_by = mock_closed_by(&mut server, RELEASE_ACCOUNT);
    let never_reopened = mock_reopened(&mut server, false);
    let manifest = mock_major_manifest_at_replacing_commit(&mut server);
    let build = mock_build_chain(&mut server);
    let create = server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(Matcher::Regex(r#""title":"chore\(release\): v1\.0\.0""#.into()))
        .expect(1)
        .with_status(201)
        .with_body(r#"{"number":89,"html_url":"https://github.com/acme/demo/pull/89"}"#)
        .create();
    let no_tagging = mock_no_tagging(&mut server);

    let report = run(&server, temp_dir.path(), false);

    assert_eq!(report.outcome, ReleaseOutcome::PullRequestCreated);
    assert_eq!(report.next_version.as_deref(), Some("1.0.0"));
    closed_by.assert();
    never_reopened.assert();
    tag_missing.assert();
    ancestry.assert();
    create.assert();
    assert_all(&range);
    assert_all(&proposal);
    assert_all(&manifest);
    assert_all(&build);
    assert_all(&no_tagging);
}

#[test]
fn replacement_marker_names_the_last_marked_commit() {
    let body = format!(
        "old\n{}\nnew\n{}\n",
        crate::release::replacement_marker("aaa111"),
        crate::release::replacement_marker("bbb222")
    );
    assert_eq!(crate::release::replacement_marker_commit(&body), Some("bbb222"));
    let marker_in_notes = format!(
        "- {}\n\n<!-- automated-release-branch: automation/release/version -->",
        crate::release::replacement_marker("aaa111")
    );
    assert_eq!(crate::release::replacement_marker_commit(&marker_in_notes), None);
    assert_eq!(
        crate::release::parse_replacement_marker(
            "x\n<!-- automated-release-replacing: bbb222 by release-app[bot] at 2026-12-25T10:00:00Z -->"
        ),
        Some(crate::release::ReplacementMarker {
            commit: "bbb222",
            closure: Some(crate::release::ReplacementClosure {
                closer: "release-app[bot]",
                closed_at: "2026-12-25T10:00:00Z",
            }),
        })
    );
    assert_eq!(
        crate::release::parse_replacement_marker(
            "<!-- automated-release-replacing: bbb222 by release-app[bot] -->"
        ),
        None
    );
    assert_eq!(crate::release::replacement_marker_commit("no marker"), None);
    assert_eq!(
        crate::release::replacement_marker_commit("<!-- automated-release-replacing: x y -->"),
        None
    );
}

/// The reopen of `number`. It matches only a reopen whose body no longer
/// carries the replacement marker.
fn mock_reopen_without_marker(server: &mut ServerGuard, number: u64) -> Vec<Mock> {
    vec![
        server
            .mock("PATCH", format!("/repos/acme/demo/pulls/{number}").as_str())
            .match_request(|request| {
                let body =
                    String::from_utf8_lossy(request.body().unwrap_or(&Vec::new())).into_owned();
                body.contains(r#""state":"open""#) && !body.contains("automated-release-replacing")
            })
            .expect(1)
            .with_status(200)
            .with_body(format!(
                r#"{{"number":{number},"html_url":"https://github.com/acme/demo/pull/{number}"}}"#
            ))
            .create(),
    ]
}

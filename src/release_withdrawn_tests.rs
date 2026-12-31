//! A release that the branch took back, or may have, is not tagged.

use mockito::Server;

use super::{
    FIX_THEN_MERGED_RELEASE, NOT_FOUND, ReleaseOutcome, TAGS_V022, assert_all, create_pr_options,
    mock_head_ref, mock_history, mock_later_manifest, mock_manifest_at, mock_no_writes, mock_range,
    mock_relation, mock_tag_lookup, mock_tagging, run, write_fixture_repo,
};
use crate::AdvancedBaseSkip;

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

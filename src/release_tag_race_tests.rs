//! Two runs can tag the same merged version at once. Only one releases it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FIX_THEN_MERGED_RELEASE, NOT_FOUND, ReleaseOutcome, TAGS_V022, assert_all, create_pr_options,
    mock_head_ref, mock_history, mock_manifest_at, mock_range, mock_relation, run,
    write_fixture_repo,
};
use crate::TagStyle;

const TAKEN: &str = "Reference already exists";

struct Race {
    name: &'static str,
    /// What the tag points to after the refused creation, if it is there.
    existing: Option<&'static str>,
    /// How the tag relates to the validated commit, read from each side.
    relations: [&'static str; 2],
    style: TagStyle,
    /// `None` when the refusal has to stay an error.
    outcome: Option<ReleaseOutcome>,
}

const RACES: [Race; 6] = [
    Race {
        name: "a run for a later commit was first",
        existing: Some("othertagobject"),
        relations: ["ahead", "behind"],
        style: TagStyle::Annotated,
        outcome: Some(ReleaseOutcome::SkippedTagExists),
    },
    Race {
        name: "a run for an earlier commit was first",
        existing: Some("othertagobject"),
        relations: ["behind", "ahead"],
        style: TagStyle::Annotated,
        outcome: Some(ReleaseOutcome::SkippedTagExists),
    },
    Race {
        name: "another run for the same commit was first",
        existing: Some("validatedsha"),
        relations: ["identical", "identical"],
        style: TagStyle::Lightweight,
        outcome: Some(ReleaseOutcome::SkippedTagExists),
    },
    Race {
        name: "an attempt of this run got through, but its answer was lost",
        existing: Some("tagobjectsha"),
        relations: ["identical", "identical"],
        style: TagStyle::Annotated,
        outcome: Some(ReleaseOutcome::Released),
    },
    Race {
        name: "the tag is on a separate history",
        existing: Some("othertagobject"),
        relations: ["diverged", "diverged"],
        style: TagStyle::Annotated,
        outcome: None,
    },
    Race {
        name: "refused although there is no tag",
        existing: None,
        relations: ["ahead", "behind"],
        style: TagStyle::Annotated,
        outcome: None,
    },
];

/// The tag shows up as soon as the run reads the manifest at the head, so the
/// run finds none before and cannot create it afterwards.
fn mock_race(server: &mut ServerGuard, race: &Race) -> Vec<Mock> {
    let manifest_read = Arc::new(AtomicBool::new(false));
    let tagged = Arc::clone(&manifest_read);
    let existing = race.existing;
    let lookup = move || existing.filter(|_| tagged.load(Ordering::SeqCst));
    let is_there = lookup.clone();
    vec![
        server
            .mock("GET", "/repos/acme/demo/git/trees/advancedsha")
            .with_body_from_request(move |_| {
                manifest_read.store(true, Ordering::SeqCst);
                r#"{"tree":[{"path":"Cargo.toml","type":"blob","mode":"100644","sha":"manifest-advancedsha"}],"truncated":false}"#.into()
            })
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/ref/tags/v0.2.3")
            .expect(2)
            .with_status_code_from_request(move |_| if is_there().is_some() { 200 } else { 404 })
            .with_body_from_request(move |_| {
                lookup().map_or_else(
                    || NOT_FOUND.into(),
                    |sha| {
                        format!(r#"{{"ref":"refs/tags/v0.2.3","object":{{"sha":"{sha}"}}}}"#).into()
                    },
                )
            })
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/refs")
            .expect(1)
            .with_status(422)
            .with_body(format!(r#"{{"message":"{TAKEN}"}}"#))
            .create(),
        server
            .mock("GET", "/repos/acme/demo/git/blobs/manifest-advancedsha")
            .with_body("[package]\nname = \"demo\"\nversion = \"0.2.3\"\n")
            .create(),
    ]
}

fn mock_tag_relations(server: &mut ServerGuard, [forward, backward]: [&str; 2]) -> [Mock; 2] {
    let tag = "refs%2Ftags%2Fv0.2.3";
    [(format!("validatedsha...{tag}"), forward), (format!("{tag}...validatedsha"), backward)].map(
        |(range, status)| {
            server
                .mock("GET", format!("/repos/acme/demo/compare/{range}?per_page=1").as_str())
                .with_status(200)
                .with_body(format!(r#"{{"status":"{status}"}}"#))
                .create()
        },
    )
}

#[test]
fn only_one_of_two_runs_releases_the_version() {
    for race in RACES {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _head = mock_head_ref(&mut server, "advancedsha", 3);
        let _relation = mock_relation(&mut server, "ahead", 2);
        let _validated = mock_manifest_at(&mut server, "validatedsha", "0.2.3");
        let _history = mock_history(&mut server, &[("advancedsha", &["validatedsha"])]);
        let _range = mock_range(&mut server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE);
        let race_mocks = mock_race(&mut server, &race);
        let _relations = mock_tag_relations(&mut server, race.relations);
        let _tag_object = super::super::mock_tag_object(&mut server);
        let releases = race.outcome == Some(ReleaseOutcome::Released);
        let release = server
            .mock("POST", "/repos/acme/demo/releases")
            .expect(usize::from(releases))
            .with_status(201)
            .with_body(r#"{"html_url":"https://github.com/acme/demo/releases/tag/v0.2.3"}"#)
            .create();
        let alias = Matcher::Regex(String::from("/tags/v0$"));
        let no_alias_read = server.mock("GET", alias.clone()).expect(0).create();
        let no_alias_update = server.mock("PATCH", alias).expect(0).create();
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.tag_style = race.style;
        release_options.update_major_alias = !releases;

        let result = run(&server, &release_options);

        match (race.outcome, result) {
            (Some(outcome), Ok(report)) => {
                assert_eq!(report.outcome, outcome, "{}", race.name);
                assert_eq!(report.commit_sha.is_some(), releases, "{}", race.name);
            }
            (None, Err(error)) => {
                assert!(format!("{error:#}").contains(TAKEN), "{}: {error:#}", race.name);
            }
            (_, result) => panic!("{}: {result:?}", race.name),
        }
        assert_all(&race_mocks);
        assert_all(&[release, no_alias_read, no_alias_update]);
    }
}

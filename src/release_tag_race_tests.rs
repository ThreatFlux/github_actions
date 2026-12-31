//! Two runs can tag the same merged version at once. Only one releases it.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use mockito::{Matcher, Mock, Server, ServerGuard};

use super::{
    FIX_THEN_MERGED_RELEASE, NOT_FOUND, ReleaseOutcome, TAGS_V022, assert_all, create_pr_options,
    mock_head_ref, mock_history, mock_manifest_at, mock_range, mock_relation, run,
    write_fixture_repo,
};
use crate::{GitHubClient, ReleasePublisher, TagStyle, github::GitHubClientOptions};

const TAKEN: &str = "Reference already exists";

struct Race {
    name: &'static str,
    /// What the tag points to after the refused creation, if it is there.
    existing: Option<&'static str>,
    /// How the tag relates to the validated commit, read from each side.
    relations: [&'static str; 2],
    /// `None` when the refusal has to stay an error.
    outcome: Option<ReleaseOutcome>,
}

const RACES: [Race; 4] = [
    Race {
        name: "a run for a later commit was first",
        existing: Some("othertagobject"),
        relations: ["ahead", "behind"],
        outcome: Some(ReleaseOutcome::SkippedTagExists),
    },
    Race {
        name: "a run for an earlier commit was first",
        existing: Some("othertagobject"),
        relations: ["behind", "ahead"],
        outcome: Some(ReleaseOutcome::SkippedTagExists),
    },
    Race {
        name: "the tag is on a separate history",
        existing: Some("othertagobject"),
        relations: ["diverged", "diverged"],
        outcome: None,
    },
    Race {
        name: "refused although there is no tag",
        existing: None,
        relations: ["ahead", "behind"],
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

/// A merged 0.2.3 at the validated commit, which the branch has moved past.
fn mock_merged_release(server: &mut ServerGuard) -> Vec<Mock> {
    let mut mocks =
        vec![mock_head_ref(server, "advancedsha", 3), mock_relation(server, "ahead", 2)];
    mocks.extend(mock_manifest_at(server, "validatedsha", "0.2.3"));
    mocks.push(mock_history(server, &[("advancedsha", &["validatedsha"])]));
    mocks.extend(mock_range(server, TAGS_V022, "v0.2.2", FIX_THEN_MERGED_RELEASE));
    mocks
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
        let _fixture = mock_merged_release(&mut server);
        let race_mocks = mock_race(&mut server, &race);
        let _relations = mock_tag_relations(&mut server, race.relations);
        let _tag_object = super::super::mock_tag_object(&mut server);
        let no_release = server.mock("POST", "/repos/acme/demo/releases").expect(0).create();
        let alias = Matcher::Regex(String::from("/tags/v0$"));
        let no_alias_read = server.mock("GET", alias.clone()).expect(0).create();
        let no_alias_update = server.mock("PATCH", alias).expect(0).create();
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.update_major_alias = true;

        let result = run(&server, &release_options);

        match (race.outcome, result) {
            (Some(outcome), Ok(report)) => {
                assert_eq!(report.outcome, outcome, "{}", race.name);
                assert_eq!(report.commit_sha, None, "{}", race.name);
            }
            (None, Err(error)) => {
                assert!(format!("{error:#}").contains(TAKEN), "{}: {error:#}", race.name);
            }
            (_, result) => panic!("{}: {result:?}", race.name),
        }
        assert_all(&race_mocks);
        assert_all(&[no_release, no_alias_read, no_alias_update]);
    }
}

/// What GitHub answers when this run creates the tag.
#[derive(Clone, Copy, PartialEq)]
enum TagAnswer {
    Created,
    /// Another run was first with exactly the same tag.
    Refused,
    /// The tag is created, but the answer is a gateway error. The retry is refused.
    Lost,
}

struct Publication {
    name: &'static str,
    style: TagStyle,
    tag: TagAnswer,
    /// The body of the release that another run has published by then.
    by_another_run: Option<&'static str>,
    release_answer_lost: bool,
    outcome: ReleaseOutcome,
}

const UNSIGNED: &str = r#"{"body":"Fixes"}"#;
const SIGNED: &str = r#"{"body":"Fixes\n\n<!-- automated-release-run: 0123 -->"}"#;

const fn publication(
    name: &'static str,
    style: TagStyle,
    tag: TagAnswer,
    by_another_run: Option<&'static str>,
    release_answer_lost: bool,
) -> Publication {
    let outcome = if by_another_run.is_some() {
        ReleaseOutcome::SkippedTagExists
    } else {
        ReleaseOutcome::Released
    };
    Publication { name, style, tag, by_another_run, release_answer_lost, outcome }
}

const PUBLICATIONS: [Publication; 9] = {
    use TagAnswer::{Created, Lost, Refused};
    use TagStyle::{Annotated, Lightweight};
    [
        publication("only run, lightweight, lost tag answer", Lightweight, Lost, None, false),
        publication("only run, annotated, lost tag answer", Annotated, Lost, None, false),
        publication("both answers lost", Lightweight, Lost, None, true),
        publication("lost release answer", Annotated, Created, None, true),
        publication(
            "identical tag object, other run done",
            Annotated,
            Refused,
            Some(UNSIGNED),
            false,
        ),
        publication("same commit, other run done", Lightweight, Refused, Some(UNSIGNED), false),
        publication("two unclear runs, other one done", Annotated, Lost, Some(SIGNED), false),
        publication("other run stopped after tagging", Annotated, Refused, None, false),
        publication("an unclear run was faster", Annotated, Created, Some(SIGNED), false),
    ]
};

/// A tag prefix as it is, and as it has to look in a request path.
type Prefix = (&'static str, &'static str);

const V: Prefix = ("v", "v");

/// Creates the tag once, and shows it from then on.
fn mock_tag(
    server: &mut ServerGuard,
    (prefix, in_path): Prefix,
    style: TagStyle,
    answer: TagAnswer,
) -> [Mock; 2] {
    let requests = Arc::new(AtomicUsize::new(0));
    let requested = Arc::clone(&requests);
    let sha = if style == TagStyle::Annotated { "tagobjectsha" } else { "validatedsha" };
    [
        server
            .mock("POST", "/repos/acme/demo/git/refs")
            .match_body(Matcher::Regex(format!("refs/tags/{prefix}0.2.3\"")))
            .expect(if answer == TagAnswer::Lost { 2 } else { 1 })
            .with_status_code_from_request(move |_| {
                match (answer, requests.fetch_add(1, Ordering::SeqCst)) {
                    (TagAnswer::Created, _) => 201,
                    (TagAnswer::Lost, 0) => 502,
                    _ => 422,
                }
            })
            .with_body(format!(r#"{{"message":"{TAKEN}"}}"#))
            .create(),
        server
            .mock("GET", format!("/repos/acme/demo/git/ref/tags/{in_path}0.2.3").as_str())
            .with_status_code_from_request(move |_| {
                if requested.load(Ordering::SeqCst) == 0 { 404 } else { 200 }
            })
            .with_body(format!(r#"{{"ref":"refs/tags/{prefix}0.2.3","object":{{"sha":"{sha}"}}}}"#))
            .create(),
    ]
}

/// Takes one release for the tag, like GitHub, and refuses every later one.
fn mock_single_release(
    server: &mut ServerGuard,
    (_, in_path): Prefix,
    published: &Arc<Mutex<Option<String>>>,
    answer_lost: bool,
) -> [Mock; 2] {
    const URL: &str = "https://github.com/acme/demo/releases/tag/v0.2.3";
    let (stored, visible, shown) =
        (Arc::clone(published), Arc::clone(published), Arc::clone(published));
    [
        server
            .mock("POST", "/repos/acme/demo/releases")
            .with_status_code_from_request(move |request| {
                let mut release = stored.lock().expect("release");
                if release.is_some() {
                    return 422;
                }
                *release = Some(request.utf8_lossy_body().expect("body").into_owned());
                if answer_lost { 502 } else { 201 }
            })
            .with_body(format!(r#"{{"html_url":"{URL}"}}"#))
            .create(),
        server
            .mock("GET", format!("/repos/acme/demo/releases/tags/{in_path}0.2.3").as_str())
            .with_status_code_from_request(move |_| {
                if visible.lock().expect("release").is_some() { 200 } else { 404 }
            })
            .with_body_from_request(move |_| {
                let release = shown.lock().expect("release").clone().unwrap_or_default();
                format!(r#"{{"html_url":"{URL}",{}"#, release.trim_start_matches('{')).into()
            })
            .create(),
    ]
}

fn mock_new_alias(server: &mut ServerGuard, (prefix, in_path): Prefix, hits: usize) -> [Mock; 2] {
    [
        server
            .mock("GET", format!("/repos/acme/demo/git/ref/tags/{in_path}0").as_str())
            .expect(hits)
            .with_status(404)
            .with_body(NOT_FOUND)
            .create(),
        server
            .mock("POST", "/repos/acme/demo/git/refs")
            .match_body(Matcher::Regex(format!("refs/tags/{prefix}0\"")))
            .expect(hits)
            .with_status(201)
            .with_body("{}")
            .create(),
    ]
}

/// Like the action's own client, but it retries without a pause.
fn publisher_with_quick_retries(server: &ServerGuard) -> ReleasePublisher {
    let options = GitHubClientOptions {
        base_url: server.url(),
        token: Some(String::from("ghp_testtoken")),
        retry_delay: std::time::Duration::ZERO,
        ..GitHubClientOptions::default()
    };
    let client = GitHubClient::with_options(options).expect("github client");
    ReleasePublisher::new(client).with_advanced_base(true)
}

#[test]
fn a_version_is_published_once_when_the_tag_is_unclear() {
    for case in PUBLICATIONS {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _fixture = mock_merged_release(&mut server);
        let _later = super::mock_later_manifest(&mut server, "advancedsha", "0.2.3");
        let _tag_object = super::super::mock_tag_object(&mut server);
        let tag = mock_tag(&mut server, V, case.style, case.tag);
        let published = Arc::new(Mutex::new(case.by_another_run.map(String::from)));
        let _release = mock_single_release(&mut server, V, &published, case.release_answer_lost);
        let releases = case.outcome == ReleaseOutcome::Released;
        let alias = mock_new_alias(&mut server, V, usize::from(releases));
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.tag_style = case.style;
        release_options.update_major_alias = true;

        let report = publisher_with_quick_retries(&server)
            .release_at_head(&release_options, "validatedsha")
            .unwrap_or_else(|error| panic!("{}: {error:#}", case.name));

        assert_eq!(report.outcome, case.outcome, "{}", case.name);
        assert_eq!(report.release_url.is_some(), releases, "{}", case.name);
        assert_eq!(report.major_alias.is_some(), releases, "{}", case.name);
        if releases {
            let body = published.lock().expect("release").clone().expect("published");
            assert!(body.contains("<!-- automated-release-run: "), "{}", case.name);
        }
        tag[0].assert();
        assert_all(&alias);
    }
}

#[test]
fn an_unclear_tag_gets_no_second_draft() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _fixture = mock_merged_release(&mut server);
    let _later = super::mock_later_manifest(&mut server, "advancedsha", "0.2.3");
    let _tag_object = super::super::mock_tag_object(&mut server);
    let _tag = mock_tag(&mut server, V, TagStyle::Annotated, TagAnswer::Refused);
    let no_draft = server.mock("POST", "/repos/acme/demo/releases").expect(0).create();

    let error = publisher_with_quick_retries(&server)
        .with_draft_release(true)
        .release_at_head(&create_pr_options(temp_dir.path()), "validatedsha")
        .expect_err("a second draft must not be created");

    assert!(error.to_string().contains("look for an existing draft"), "{error:#}");
    no_draft.assert();
}

#[test]
fn a_refused_release_stays_an_error_when_none_is_published() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let _fixture = mock_merged_release(&mut server);
    let _later = super::mock_later_manifest(&mut server, "advancedsha", "0.2.3");
    let _tag_object = super::super::mock_tag_object(&mut server);
    let _tag = mock_tag(&mut server, V, TagStyle::Annotated, TagAnswer::Created);
    let _refused = server
        .mock("POST", "/repos/acme/demo/releases")
        .with_status(422)
        .with_body(r#"{"message":"Validation Failed"}"#)
        .create();
    let _none = server
        .mock("GET", "/repos/acme/demo/releases/tags/v0.2.3")
        .with_status(404)
        .with_body(NOT_FOUND)
        .create();

    let error = publisher_with_quick_retries(&server)
        .release_at_head(&create_pr_options(temp_dir.path()), "validatedsha")
        .expect_err("the refusal must stay visible");

    assert!(format!("{error:#}").contains("Validation Failed"), "{error:#}");
}

/// GitHub may have created the draft before the gateway failed or the answer was
/// cut off, and it would accept a second one. A rate limit is refused before anything is created.
#[test]
fn a_draft_is_sent_again_only_when_github_did_not_take_it() {
    const DRAFT: &str = r#"{"html_url":"https://github.com/acme/demo/releases/1","draft":true}"#;
    let cut_off = &DRAFT[..20];
    for (first_answer, body, requests) in [(502, DRAFT, 1), (201, cut_off, 1), (429, DRAFT, 2)] {
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let _fixture = mock_merged_release(&mut server);
        let _later = super::mock_later_manifest(&mut server, "advancedsha", "0.2.3");
        let _tag_object = super::super::mock_tag_object(&mut server);
        let _tag = mock_tag(&mut server, V, TagStyle::Annotated, TagAnswer::Created);
        let sent = AtomicUsize::new(0);
        let drafts = server
            .mock("POST", "/repos/acme/demo/releases")
            .match_body(Matcher::Regex(String::from(r#""draft":true"#)))
            .expect(requests)
            .with_status_code_from_request(move |_| match sent.fetch_add(1, Ordering::SeqCst) {
                0 => first_answer,
                _ => 201,
            })
            .with_body(body)
            .create();

        let result = publisher_with_quick_retries(&server)
            .with_draft_release(true)
            .release_at_head(&create_pr_options(temp_dir.path()), "validatedsha");

        if requests == 1 {
            let error = result.expect_err("an unclear answer must stop the run");
            assert!(error.to_string().contains("may exist already"), "{error:#}");
        } else {
            assert_eq!(result.expect("release report").outcome, ReleaseOutcome::Released);
        }
        drafts.assert();
    }
}

/// A `#` would end the path of a request, so the run would ask for another tag.
#[test]
fn a_lost_answer_is_recovered_for_every_tag_prefix() {
    for prefix in [("release#", "release%23"), ("demo/50%-v", "demo/50%25-v")] {
        let (raw, _) = prefix;
        let temp_dir = write_fixture_repo();
        let mut server = Server::new();
        let tags = TAGS_V022.replace("v0.2.2", &format!("{raw}0.2.2"));
        let base = urlencoding::encode(raw).into_owned() + "0.2.2";
        let _head = mock_head_ref(&mut server, "validatedsha", 2);
        let _range = mock_range(&mut server, &tags, &base, FIX_THEN_MERGED_RELEASE);
        let _manifest = mock_manifest_at(&mut server, "validatedsha", "0.2.3");
        let _tag_object = super::super::mock_tag_object(&mut server);
        let [tag, tag_read] = mock_tag(&mut server, prefix, TagStyle::Annotated, TagAnswer::Lost);
        let published = Arc::new(Mutex::new(None));
        let [_release, release_read] = mock_single_release(&mut server, prefix, &published, true);
        let alias = mock_new_alias(&mut server, prefix, 1);
        let mut release_options = create_pr_options(temp_dir.path());
        release_options.tag_prefix = String::from(raw);
        release_options.update_major_alias = true;

        let report = publisher_with_quick_retries(&server)
            .release_at_head(&release_options, "validatedsha")
            .unwrap_or_else(|error| panic!("{raw}: {error:#}"));

        assert_eq!(report.outcome, ReleaseOutcome::Released, "{raw}");
        assert_eq!(report.major_alias, Some(format!("{raw}0")));
        // Once before the tag is created, and once after it was refused.
        tag_read.expect(2).assert();
        assert_all(&[tag, release_read]);
        assert_all(&alias);
    }
}

/// Two runs that make the same release commit in the same second get the same
/// SHA, so a run cannot take a tag on its own commit for its own tag either.
#[test]
fn a_tag_on_the_commit_that_this_run_made_can_be_from_another_run() {
    let temp_dir = write_fixture_repo();
    let mut server = Server::new();
    let requested = Arc::new(AtomicBool::new(false));
    let is_requested = Arc::clone(&requested);
    let _head = mock_head_ref(&mut server, "basecommitsha", 2);
    let _tags = super::super::mock_tags(&mut server, super::super::TAGS_V023);
    let _range = super::super::mock_compare(&mut server, super::super::FEAT_AND_FIX);
    let _build = super::super::mock_build_chain(&mut server);
    let _advance = server
        .mock("PATCH", "/repos/acme/demo/git/refs/heads/main")
        .with_body(r#"{"ref":"refs/heads/main"}"#)
        .create();
    let _tag_object = super::super::mock_tag_object(&mut server);
    let _refused = server
        .mock("POST", "/repos/acme/demo/git/refs")
        .with_status_code_from_request(move |_| {
            requested.store(true, Ordering::SeqCst);
            422
        })
        .with_body(format!(r#"{{"message":"{TAKEN}"}}"#))
        .create();
    let _tag =
        server
            .mock("GET", "/repos/acme/demo/git/ref/tags/v0.3.0")
            .with_status_code_from_request(move |_| {
                if is_requested.load(Ordering::SeqCst) { 200 } else { 404 }
            })
            .with_body(r#"{"ref":"refs/tags/v0.3.0","object":{"sha":"tagobjectsha"}}"#)
            .create();
    let no_draft = server.mock("POST", "/repos/acme/demo/releases").expect(0).create();

    let error = super::super::publisher(&server)
        .with_draft_release(true)
        .release(&super::super::options(temp_dir.path()))
        .expect_err("a second draft must not be created");

    assert!(error.to_string().contains("no other release run is active"), "{error:#}");
    no_draft.assert();
}

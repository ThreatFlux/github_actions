#![allow(clippy::significant_drop_tightening)]

use std::{fs, io::Write as _, time::Duration};

use flate2::{Compression, write::GzEncoder};
use mockito::{Matcher, Server, ServerGuard};
use tempfile::{TempDir, tempdir};

use super::{VersionPinOptions, VersionPinReport, VersionPinUpdater};
use crate::{
    apt::AptClient,
    crates_io::{CratesIoClient, CratesIoClientOptions},
    github::{GitHubClient, GitHubClientOptions},
    model::FileUpdate,
};

const ENV_FILE: &str = "# tools\nDEMO_VERSION=1.2.0 # keep\nOTHER_VERSION=9.0.0\n";
const RELEASES: &str = r#"[
    {"tag_name":"v2.0.0","draft":false,"prerelease":false},
    {"tag_name":"v1.4.0-rc.1","draft":false,"prerelease":false},
    {"tag_name":"v1.3.9","draft":true,"prerelease":false},
    {"tag_name":"v1.3.8","draft":false,"prerelease":true},
    {"tag_name":"v1.3.0","draft":false,"prerelease":false},
    {"tag_name":"v1.2.5","draft":false,"prerelease":false},
    {"tag_name":"v1.2.0","draft":false,"prerelease":false}
]"#;

struct Fixture {
    dir: TempDir,
    server: ServerGuard,
}

impl Fixture {
    fn new(pins: &str) -> Self {
        let dir = tempdir().expect("tempdir");
        let server = Server::new();
        let pins = pins.replace("$APT", &server.url());
        fs::write(dir.path().join("pins.toml"), format!("schema = 1\n{pins}")).expect("pins");
        fs::write(dir.path().join("tools.env"), ENV_FILE).expect("tools.env");
        Self { dir, server }
    }

    fn releases(mut self, body: &str) -> Self {
        self.server
            .mock("GET", "/repos/acme/demo/releases")
            .match_query(Matcher::Any)
            .with_body(body)
            .create();
        self
    }

    fn apt(mut self, architecture: &str, version: &str) -> Self {
        let mut index = GzEncoder::new(Vec::new(), Compression::fast());
        write!(index, "Package: demo\nVersion: {version}\n\nPackage: demo-doc\nVersion: 1\n")
            .expect("index");
        self.server
            .mock("GET", format!("/dists/stable/main/binary-{architecture}/Packages.gz").as_str())
            .with_body(index.finish().expect("gzip"))
            .create();
        self
    }

    fn try_run(&self) -> anyhow::Result<VersionPinReport> {
        let github = GitHubClient::with_options(GitHubClientOptions {
            base_url: self.server.url(),
            max_retries: 0,
            ..GitHubClientOptions::default()
        })?;
        let crates_io = CratesIoClient::with_options(&CratesIoClientOptions {
            base_url: self.server.url(),
            max_retries: 0,
            ..CratesIoClientOptions::default()
        })?;
        let apt = AptClient::with_retries(0, Duration::ZERO)?;
        VersionPinUpdater::new(github, crates_io, apt).check(&VersionPinOptions {
            repo_root: self.dir.path().to_path_buf(),
            pins_file: "pins.toml".into(),
        })
    }

    fn run(&self) -> VersionPinReport {
        self.try_run().expect("version pin report")
    }

    fn apply(&self) -> VersionPinReport {
        let report = self.run();
        report.apply().expect("apply");
        report
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.dir.path().join(file)).expect("read file")
    }
}

fn demo_pin(extra: &str) -> String {
    format!(
        r#"
[[pin]]
name = "demo"
file = "tools.env"
key = "DEMO_VERSION"
source = {{ type = "github-releases", repository = "acme/demo" }}
{extra}
"#
    )
}

const APT: &str = r#"
[pin.apt]
repository = "$APT/"
suite = "stable"
package = "demo"
version = "1:{version}-1"
architectures = ["amd64", "arm64"]
"#;

#[test]
fn outdated_pin_is_reported_without_writing() {
    let fixture = Fixture::new(&demo_pin("")).releases(RELEASES);
    let report = fixture.run();

    let entry = &report.entries[0];
    assert_eq!((entry.current_version.as_str(), entry.latest_version.as_str()), ("1.2.0", "1.3.0"));
    assert_eq!(entry.line_number, 2);
    // Outside the tracked major, so it is mentioned and not proposed.
    assert_eq!(entry.newer_line.as_deref(), Some("2.0.0"));
    assert_eq!(report.status_problems(), ["demo: 1.2.0 is behind 1.3.0"]);
    assert_eq!(fixture.read("tools.env"), ENV_FILE);
}

#[test]
fn apply_rewrites_only_the_pinned_version() {
    let fixture = Fixture::new(&demo_pin("")).releases(RELEASES);

    let dry_run = fixture.run();
    assert_eq!(dry_run.changes.len(), 1);
    assert_eq!(fixture.read("tools.env"), ENV_FILE);

    let report = fixture.apply();
    assert_eq!(report.unresolved_problems(), Vec::<String>::new());
    assert_eq!(fixture.read("tools.env"), ENV_FILE.replace("1.2.0", "1.3.0"));
    assert_eq!(fixture.run().status_problems(), Vec::<String>::new());
}

#[test]
fn track_limits_how_far_a_pin_moves() {
    for (track, latest, newer) in
        [("minor", "1.2.5", Some("2.0.0")), ("major", "1.3.0", Some("2.0.0"))]
    {
        let fixture = Fixture::new(&demo_pin(&format!("track = \"{track}\""))).releases(RELEASES);
        let report = fixture.run();
        assert_eq!(report.entries[0].latest_version, latest, "{track}");
        assert_eq!(report.entries[0].newer_line.as_deref(), newer, "{track}");
    }
}

#[test]
fn report_only_pin_is_never_rewritten() {
    let fixture = Fixture::new(&demo_pin("report-only = true")).releases(RELEASES);
    let report = fixture.apply();

    assert_eq!(report.changes.len(), 0);
    assert_eq!(fixture.read("tools.env"), ENV_FILE);
    assert_eq!(report.unresolved_problems().len(), 1);
}

#[test]
fn failed_lookup_is_never_current_and_does_not_hide_other_pins() {
    let pins = format!(
        "{}{}",
        demo_pin(""),
        r#"
[[pin]]
name = "other"
file = "tools.env"
key = "OTHER_VERSION"
source = { type = "github-releases", repository = "acme/unavailable" }
"#
    );
    let mut fixture = Fixture::new(&pins).releases(RELEASES);
    fixture
        .server
        .mock("GET", "/repos/acme/unavailable/releases")
        .match_query(Matcher::Any)
        .with_status(500)
        .create();
    let report = fixture.run();

    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.changes.len(), 1);
    assert_eq!(report.failures[0].name, "other");
    let unresolved = report.unresolved_problems();
    assert_eq!(unresolved.len(), 1);
    assert!(unresolved[0].starts_with("other: lookup failed:"), "{unresolved:?}");
}

#[test]
fn unusable_upstream_lists_are_failures() {
    for (releases, expected) in [
        ("[]", "found no stable version"),
        (r#"[{"tag_name":"nightly","draft":false,"prerelease":false}]"#, "found no stable version"),
        (
            r#"[{"tag_name":"v1.1.0","draft":false,"prerelease":false}]"#,
            "newer than every upstream",
        ),
        (
            r#"[{"tag_name":"v3.0.0","draft":false,"prerelease":false}]"#,
            "no stable version on the line",
        ),
        ("<html>", "failed to decode releases"),
    ] {
        let report = Fixture::new(&demo_pin("")).releases(releases).run();
        assert_eq!(report.entries.len(), 0, "{releases}");
        assert!(report.failures[0].error.contains(expected), "{}", report.failures[0].error);
    }
}

#[test]
fn unmatched_and_conflicting_pins_are_failures() {
    for (pattern, expected) in [
        ("MISSING=(?P<version>.+)", "no match in tools.env"),
        ("_VERSION=(?P<version>[0-9.]+)", "holds both 1.2.0 and 9.0.0"),
        ("DEMO_VERSION=([0-9.]+)", "needs a (?P<version>...) group"),
    ] {
        let pins =
            demo_pin("").replace("key = \"DEMO_VERSION\"", &format!("pattern = '{pattern}'"));
        let report = Fixture::new(&pins).releases(RELEASES).run();
        assert!(report.failures[0].error.contains(expected), "{}", report.failures[0].error);
    }
}

#[test]
fn update_waits_until_every_architecture_has_the_package() {
    let pins = demo_pin(APT);
    let partial =
        Fixture::new(&pins).releases(RELEASES).apt("amd64", "1:1.3.0-1").apt("arm64", "1:1.2.0-1");
    let report = partial.apply();

    assert_eq!(report.changes.len(), 0);
    assert_eq!(report.entries[0].latest_missing_for, ["arm64"]);
    assert_eq!(report.entries[0].current_missing_for, ["amd64"]);
    assert_eq!(report.unresolved_problems().len(), 1);

    let complete =
        Fixture::new(&pins).releases(RELEASES).apt("amd64", "1:1.3.0-1").apt("arm64", "1:1.3.0-1");
    let report = complete.apply();
    assert_eq!(report.changes[0].to_version, "1.3.0");
    assert_eq!(report.unresolved_problems().len(), 0);
}

#[test]
fn vanished_package_is_a_problem_even_when_the_version_is_latest() {
    let fixture = Fixture::new(&demo_pin(APT).replace("[pin.apt]", "track = \"minor\"\n[pin.apt]"))
        .releases(r#"[{"tag_name":"v1.2.0","draft":false,"prerelease":false}]"#)
        .apt("amd64", "1:1.2.0-2")
        .apt("arm64", "1:1.2.0-1");
    let report = fixture.run();

    assert!(!report.entries[0].update_needed);
    assert_eq!(report.entries[0].status_label(), "package-missing");
    assert_eq!(
        report.status_problems(),
        ["demo: the apt repository no longer lists 1.2.0 for amd64"]
    );
}

#[test]
fn a_package_that_no_index_lists_is_a_problem() {
    let pins = demo_pin(APT).replace("package = \"demo\"", "package = \"absent\"");
    let fixture = Fixture::new(&pins)
        .releases(r#"[{"tag_name":"v1.2.0","draft":false,"prerelease":false}]"#)
        .apt("amd64", "1:1.2.0-1")
        .apt("arm64", "1:1.2.0-1");
    let report = fixture.run();

    assert_eq!(report.entries[0].status_label(), "package-missing");
    let expected = ["demo: the apt repository no longer lists 1.2.0 for amd64, arm64"];
    assert_eq!(report.status_problems(), expected);
    assert_eq!(report.unresolved_problems(), expected);
}

#[test]
fn unreadable_apt_index_is_a_failure_and_not_a_missing_package() {
    let mut missing = Fixture::new(&demo_pin(APT)).releases(RELEASES);
    missing
        .server
        .mock("GET", "/dists/stable/main/binary-amd64/Packages.gz")
        .with_status(404)
        .create();
    let report = missing.run();
    assert_eq!(report.entries.len(), 0);
    assert!(report.failures[0].error.contains("404"), "{}", report.failures[0].error);

    let mut corrupt = Fixture::new(&demo_pin(APT)).releases(RELEASES);
    corrupt
        .server
        .mock("GET", "/dists/stable/main/binary-amd64/Packages.gz")
        .with_body("not gzip")
        .create();
    let report = corrupt.run();
    assert!(report.failures[0].error.contains("failed to decode"), "{}", report.failures[0].error);
}

#[test]
fn tags_and_crates_are_supported_sources() {
    let mut fixture = Fixture::new(
        r#"
[[pin]]
name = "tagged"
file = "Dockerfile"
key = "TAGGED_VERSION"
source = { type = "github-tags", repository = "acme/tagged", tag-prefix = "tagged-" }

[[pin]]
name = "crate"
file = "Dockerfile"
pattern = 'cargo install demo@(?P<version>\S+)'
source = { type = "crates-io", crate = "demo" }
"#,
    );
    fs::write(
        fixture.dir.path().join("Dockerfile"),
        "ARG TAGGED_VERSION=\"8.0.1\"\nRUN cargo install demo@0.1.0\nRUN cargo install demo@0.1.0 --bin x\n",
    )
    .expect("Dockerfile");
    fixture
        .server
        .mock("GET", "/repos/acme/tagged/tags")
        .match_query(Matcher::Any)
        .with_body(
            r#"[{"name":"tagged-8.0.2-beta1"},{"name":"tagged-8.0.2"},{"name":"v8.9.9"},{"name":"tagged-8.0.1"}]"#,
        )
        .create();
    fixture
        .server
        .mock("GET", "/crates/demo")
        .with_body(
            r#"{"versions":[{"num":"0.3.0","yanked":true},{"num":"0.2.0","yanked":false},{"num":"0.3.0-rc.1","yanked":false},{"num":"0.1.0","yanked":false}]}"#,
        )
        .create();

    let report = fixture.apply();
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(report.file_updates.len(), 1);
    assert_eq!(
        fixture.read("Dockerfile"),
        "ARG TAGGED_VERSION=\"8.0.2\"\nRUN cargo install demo@0.2.0\nRUN cargo install demo@0.2.0 --bin x\n"
    );
}

#[test]
fn invalid_declarations_stop_the_run() {
    for (pins, expected) in [
        (String::new(), "declares no pins"),
        (demo_pin("").repeat(2), "declared twice"),
        (demo_pin("").replace("tools.env", "../tools.env"), "inside the repository"),
        (demo_pin("").replace("\"tools.env\"", r"'dir\tools.env'"), "has a backslash"),
        (demo_pin("unknown = 1"), "unknown field"),
        (demo_pin("").replace("repository =", "repo ="), "failed to parse"),
        (demo_pin(APT).replace("1:{version}-1", "1:1.2.0-1"), "needs {version}"),
        (demo_pin(APT).replace(r#"["amd64", "arm64"]"#, "[]"), "no apt architectures"),
    ] {
        let error = Fixture::new(&pins).try_run().expect_err(expected);
        assert!(format!("{error:#}").contains(expected), "{error:#}");
    }
}

#[test]
fn a_pin_that_would_edit_a_cargo_manifest_is_refused() {
    let manifest = "[package]\nname = \"app\"\n\n[dependencies]\nleft = \"1.2.0\"\n";
    let pins = demo_pin("").replace("tools.env", "app/Cargo.toml").replace("DEMO_VERSION", "left");
    let fixture = Fixture::new(&(demo_pin("").replace("\"demo\"", "\"other\"") + &pins));
    fs::create_dir(fixture.dir.path().join("app")).expect("directory");
    fs::write(fixture.dir.path().join("app/Cargo.toml"), manifest).expect("manifest");
    let error = fixture.try_run().expect_err("refusal");

    assert!(error.to_string().contains("update dependencies with --cargo"), "{error:#}");
    // The other pin does not move either.
    assert_eq!(fixture.read("tools.env"), ENV_FILE);

    // A pin that is only reported edits nothing.
    let pins = pins.replace("key =", "report-only = true\nkey =");
    fs::write(fixture.dir.path().join("pins.toml"), format!("schema = 1\n{pins}")).expect("pins");
    let report = fixture.releases(RELEASES).run();
    assert_eq!(report.status_problems().len(), 1);
    assert_eq!(report.file_updates, []);
}

#[test]
fn a_file_that_changed_since_it_was_read_stops_every_write() {
    let second =
        demo_pin("").replace("name = \"demo\"", "name = \"second\"").replace("tools.env", "z.env");
    let fixture = Fixture::new(&(demo_pin("") + &second)).releases(RELEASES);
    let last = fixture.dir.path().join("z.env");
    fs::write(&last, ENV_FILE).expect("second file");
    let report = fixture.run();
    assert_eq!(report.file_updates.len(), 2);

    let edited = format!("{ENV_FILE}NEW=1\n");
    fs::write(&last, &edited).expect("edit");
    let error = report.apply().expect_err("changed file");
    assert!(error.to_string().contains("z.env changed while"), "{error:#}");
    // The first file is unchanged on disk and still not written.
    assert_eq!(fixture.read("tools.env"), ENV_FILE);
    assert_eq!(fixture.read("z.env"), edited);
}

#[test]
fn update_digest_covers_every_path_and_content() {
    let digest = |files: &[(&str, &str)]| {
        let report = VersionPinReport {
            file_updates: files
                .iter()
                .map(|(file, content)| FileUpdate {
                    file: format!("/work/{file}").into(),
                    updated_content: (*content).to_owned(),
                })
                .collect(),
            ..VersionPinReport::default()
        };
        report.update_digest("/work".as_ref()).expect("digest")
    };
    let reference = digest(&[("a", "1"), ("b", "2")]);

    assert_eq!(reference.len(), 64);
    assert_eq!(digest(&[]).len(), 64);
    for other in [&[][..], &[("a", "1")], &[("a", "1"), ("b", "3")], &[("a", "1"), ("c", "2")]] {
        assert_ne!(digest(other), reference);
    }
}

fn release_page(tags: impl Iterator<Item = String>) -> String {
    let releases = tags
        .map(|tag| format!(r#"{{"tag_name":"{tag}","draft":false,"prerelease":false}}"#))
        .collect::<Vec<_>>();
    format!("[{}]", releases.join(","))
}

#[test]
fn a_recent_backport_does_not_hide_a_newer_version_on_a_later_page() {
    let mut fixture = Fixture::new(&demo_pin(""));
    // The pin is on page one, below a backport published after 1.3.0.
    let first = ["v1.2.1", "v1.2.0"].map(String::from).into_iter();
    let first = first.chain((0..98).map(|patch| format!("v0.9.{patch}")));
    for (number, body) in
        [("1", release_page(first)), ("2", release_page([String::from("v1.3.0")].into_iter()))]
    {
        fixture
            .server
            .mock("GET", "/repos/acme/demo/releases")
            .match_query(Matcher::UrlEncoded("page".into(), number.into()))
            .with_body(body)
            .create();
    }
    assert_eq!(fixture.run().status_problems(), ["demo: 1.2.0 is behind 1.3.0"]);
}

#[test]
fn a_release_list_that_never_ends_is_a_failure() {
    let page = release_page((0..100).map(|patch| format!("v1.2.{patch}")));
    let report = Fixture::new(&demo_pin("")).releases(&page).run();
    assert_eq!(report.entries, []);
    assert!(report.failures[0].error.contains("more releases than"), "{:?}", report.failures);
}

#[test]
fn pins_that_cover_the_same_text_stop_the_run_before_any_edit() {
    let second = demo_pin("").replace("name = \"demo\"", "name = \"again\"");
    let fixture = Fixture::new(&(demo_pin("") + &second)).releases(RELEASES);
    let error = fixture.try_run().expect_err("overlap");

    assert!(format!("{error:#}").contains("'again' and 'demo' cover the same text"), "{error:#}");
    assert_eq!(fixture.read("tools.env"), ENV_FILE);
}

#[test]
fn every_pin_is_read_from_the_unedited_file() {
    // Once `demo` moves to 1.3.0, this pattern would no longer match.
    let second = r#"
[[pin]]
name = "other"
file = "tools.env"
pattern = 'DEMO_VERSION=1\.2\.0 # keep\nOTHER_VERSION=(?P<version>\S+)'
source = { type = "crates-io", crate = "other" }
"#;
    let mut fixture = Fixture::new(&(demo_pin("") + second)).releases(RELEASES);
    fixture
        .server
        .mock("GET", "/crates/other")
        .match_query(Matcher::Any)
        .with_body(r#"{"crate":{"max_version":"9.1.0","max_stable_version":"9.1.0"},"versions":[{"num":"9.1.0","yanked":false}]}"#)
        .create();
    let report = fixture.apply();

    assert_eq!(report.failures, []);
    assert_eq!(report.entries[1].current_version, "9.0.0");
    assert_eq!(
        fixture.read("tools.env"),
        ENV_FILE.replace("1.2.0", "1.3.0").replace("9.0.0", "9.1.0")
    );
}

#[cfg(unix)]
#[test]
fn a_second_name_for_a_pinned_file_is_refused() {
    let linked = demo_pin("")
        .replace("name = \"demo\"", "name = \"linked\"")
        .replace("tools.env", "linked.env")
        .replace("DEMO_VERSION", "OTHER_VERSION");
    let fixture = Fixture::new(&(demo_pin("") + &linked)).releases(RELEASES);
    std::os::unix::fs::symlink("tools.env", fixture.dir.path().join("linked.env")).expect("link");
    let report = fixture.apply();

    assert_eq!(report.failures.len(), 1);
    assert!(report.failures[0].error.contains("is a link"), "{:?}", report.failures);
    // The pin that names the file itself still moves.
    assert_eq!(fixture.read("tools.env"), ENV_FILE.replace("1.2.0", "1.3.0"));
}

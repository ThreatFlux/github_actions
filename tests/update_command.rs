//! Runs the built `update` command, with and without `cargo` on the `PATH`. The
//! container action has no `cargo`.

use std::{
    ffi::OsString,
    fs,
    path::Path,
    process::{Command, Output},
};

use mockito::{Matcher, Mock, Server, ServerGuard};
use tempfile::TempDir;

const MANIFEST: &str = r#"[package]
name = "demo"
version = "0.1.0"
edition = "2024"

[dependencies]
leaf = "1.0.0"
"#;
const LOCKFILE: &str = r#"version = 4

[[package]]
name = "demo"
version = "0.1.0"
dependencies = [
 "leaf",
]

[[package]]
name = "leaf"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "0000000000000000000000000000000000000000000000000000000000000000"
"#;
const NEW_CHECKSUM: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const WORKFLOW: &str = "steps:\n  - uses: actions/checkout@v4\n";

/// A checkout whose dependency `leaf` can go from 1.0.0 to 1.1.0. Cargo finds
/// 1.1.0 in the vendored source, so it needs no network.
fn checkout() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let checksum = format!(r#"{{"files":{{}},"package":"{NEW_CHECKSUM}"}}"#);
    for (file, content) in [
        ("Cargo.toml", MANIFEST),
        ("Cargo.lock", LOCKFILE),
        ("src/lib.rs", "//! Demo.\n"),
        (".github/workflows/ci.yml", WORKFLOW),
        (
            ".cargo/config.toml",
            "[source.crates-io]\nreplace-with = \"local\"\n[source.local]\ndirectory = \"vendor\"\n",
        ),
        (
            "vendor/leaf/Cargo.toml",
            "[package]\nname = \"leaf\"\nversion = \"1.1.0\"\nedition = \"2024\"\n",
        ),
        ("vendor/leaf/src/lib.rs", "//! Leaf.\n"),
        ("vendor/leaf/.cargo-checksum.json", checksum.as_str()),
    ] {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, content).expect(file);
    }
    dir
}

fn read(dir: &TempDir, file: &str) -> String {
    fs::read_to_string(dir.path().join(file)).expect(file)
}

/// Upstream versions, and a repository that accepts a pull request.
fn server() -> (ServerGuard, Vec<Mock>) {
    let mut server = Server::new();
    let mocks = [
        ("GET", "/crates/leaf", r#"{"crate":{"id":"leaf","name":"leaf","max_version":"1.1.0","max_stable_version":"1.1.0","newest_version":"1.1.0"}}"#),
        ("GET", "/repos/actions/checkout/releases/latest", r#"{"tag_name":"v5"}"#),
        ("GET", "/repos/actions/checkout/commits/v5", r#"{"sha":"de0fac2e4500dabe0009e67214ff5f5447ce83dd"}"#),
        ("GET", "/user", r#"{"login":"octocat"}"#),
        ("GET", "/repos/acme/demo", r#"{"default_branch":"main"}"#),
        ("GET", "/repos/acme/demo/git/ref/heads/main", r#"{"object":{"sha":"base"}}"#),
        ("GET", "/repos/acme/demo/git/commits/base", r#"{"tree":{"sha":"basetree"}}"#),
        ("POST", "/repos/acme/demo/git/refs", r#"{"ref":"refs/heads/updates"}"#),
        ("POST", "/repos/acme/demo/git/trees", r#"{"sha":"tree"}"#),
        ("POST", "/repos/acme/demo/git/commits", r#"{"sha":"commit"}"#),
        ("PATCH", "/repos/acme/demo/git/refs/heads/updates", r#"{"object":{"sha":"commit"}}"#),
        ("POST", "/repos/acme/demo/issues/7/labels", "{}"),
    ]
    .map(|(method, path, body)| server.mock(method, path).with_body(body).create());
    (server, mocks.into())
}

fn blob(server: &mut ServerGuard, content: &str, uploads: usize) -> Mock {
    server
        .mock("POST", "/repos/acme/demo/git/blobs")
        .match_body(Matcher::Regex(content.to_owned()))
        .with_body(r#"{"sha":"blob"}"#)
        .expect(uploads)
        .create()
}

fn pull_request(server: &mut ServerGuard, body: Matcher) -> Mock {
    server
        .mock("POST", "/repos/acme/demo/pulls")
        .match_body(body)
        .with_body(r#"{"number":7,"html_url":"https://example.test/7"}"#)
        .create()
}

/// Run `update` in `dir`. `path` replaces the `PATH`.
fn update(dir: &Path, server: &ServerGuard, path: Option<&Path>, args: &[&str]) -> Output {
    let path = path.map_or_else(
        || std::env::var_os("PATH").expect("PATH"),
        |path| OsString::from(path.as_os_str()),
    );
    Command::new(env!("CARGO_BIN_EXE_github-actions-maintainer"))
        .arg("update")
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("NO_PROXY", "127.0.0.1")
        .env("GITHUB_API_BASE_URL", server.url())
        .env("CRATES_IO_API_BASE_URL", server.url())
        .output()
        .expect("run the command")
}

const PROPOSE: [&str; 8] = [
    "--create-pr",
    "--token=ghs_testtoken",
    "--owner",
    "acme",
    "--repo-name",
    "demo",
    "--branch-name",
    "updates",
];

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn a_pull_request_works_from_the_default_root() {
    let dir = checkout();
    let (mut server, _mocks) = server();
    let workflow = blob(&mut server, "actions/checkout@de0fac2e", 1);
    let pull = pull_request(&mut server, Matcher::Any);
    let output = update(dir.path(), &server, None, &PROPOSE);
    assert!(output.status.success(), "{}", text(&output));
    workflow.assert();
    pull.assert();
    assert_eq!(read(&dir, ".github/workflows/ci.yml"), WORKFLOW);
}

#[test]
fn applying_without_cargo_changes_no_file() {
    let (dir, empty) = (checkout(), tempfile::tempdir().expect("tempdir"));
    let (server, _mocks) = server();
    for target in ["--cargo", "--all"] {
        let output = update(dir.path(), &server, Some(empty.path()), &[target]);
        let printed = text(&output);
        assert!(!output.status.success(), "{printed}");
        assert!(
            printed.contains("no file was changed") && printed.contains("create-pr"),
            "{printed}"
        );
        assert_eq!(read(&dir, "Cargo.toml"), MANIFEST, "{target}");
        assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE, "{target}");
        assert_eq!(read(&dir, ".github/workflows/ci.yml"), WORKFLOW, "{target}");
    }
}

#[test]
fn applying_without_a_lockfile_needs_no_cargo() {
    let (dir, empty) = (checkout(), tempfile::tempdir().expect("tempdir"));
    fs::remove_file(dir.path().join("Cargo.lock")).expect("remove lockfile");
    let (server, _mocks) = server();
    let output = update(dir.path(), &server, Some(empty.path()), &["--cargo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(read(&dir, "Cargo.toml"), MANIFEST.replace("1.0.0", "1.1.0"));
}

#[test]
fn applying_with_cargo_updates_every_file() {
    let dir = checkout();
    let (server, _mocks) = server();
    let output = update(dir.path(), &server, None, &["--all"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(read(&dir, "Cargo.toml"), MANIFEST.replace("1.0.0", "1.1.0"));
    assert!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
    assert!(read(&dir, ".github/workflows/ci.yml").contains("# v5"));
}

#[test]
fn a_pull_request_contains_the_refreshed_lockfile() {
    let dir = checkout();
    let (mut server, _mocks) = server();
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let lockfile = blob(&mut server, NEW_CHECKSUM, 1);
    let _pull = pull_request(&mut server, Matcher::Any);
    let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(!printed.contains("::warning::"), "{printed}");
    manifest.assert();
    lockfile.assert();
    // The checkout is only read.
    assert_eq!(read(&dir, "Cargo.toml"), MANIFEST);
    assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE);
}

#[test]
fn a_pull_request_without_cargo_names_the_stale_lockfile() {
    let (dir, empty) = (checkout(), tempfile::tempdir().expect("tempdir"));
    let (mut server, _mocks) = server();
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let note = Matcher::Regex(String::from("`Cargo.lock`.*cargo update --workspace"));
    let pull = pull_request(&mut server, note);
    let output =
        update(dir.path(), &server, Some(empty.path()), &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("::warning::") && printed.contains("Cargo.lock"), "{printed}");
    manifest.assert();
    pull.assert();
}

#[test]
fn a_pull_request_leaves_an_ignored_lockfile_out() {
    let dir = checkout();
    fs::write(dir.path().join(".gitignore"), "Cargo.lock\n").expect("gitignore");
    for args in [&["init", "--quiet"][..], &["add", "."]] {
        let git = Command::new("git").args(args).current_dir(dir.path()).status().expect("git");
        assert!(git.success());
    }
    let (mut server, _mocks) = server();
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let _pull = pull_request(&mut server, Matcher::Any);
    let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success() && !printed.contains("::warning::"), "{printed}");
    manifest.assert();
}

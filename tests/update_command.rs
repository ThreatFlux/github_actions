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

/// Let Git track the files of a checkout, without the `ignored` one.
fn track(dir: &TempDir, ignored: &str) {
    fs::write(dir.path().join(".gitignore"), ignored).expect("gitignore");
    for args in [&["init", "--quiet"][..], &["add", "."]] {
        let git = Command::new("git").args(args).current_dir(dir.path()).status().expect("git");
        assert!(git.success());
    }
}

fn read(dir: &TempDir, file: &str) -> String {
    fs::read_to_string(dir.path().join(file)).expect(file)
}

/// The place of the request that creates a branch among the mocks of [`server`].
const BRANCH: usize = 7;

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

/// The files on the base branch of the repository.
fn base(server: &mut ServerGuard, files: &[(&str, &str)]) -> Vec<Mock> {
    let entries = files
        .iter()
        .map(|(file, _)| {
            format!(r#"{{"path":"{file}","mode":"100644","type":"blob","sha":"on-base-{file}"}}"#)
        })
        .collect::<Vec<_>>()
        .join(",");
    let mut mocks = vec![
        server
            .mock("GET", "/repos/acme/demo/git/trees/basetree")
            .with_body(format!(r#"{{"tree":[{entries}],"truncated":false}}"#))
            .create(),
    ];
    mocks.extend(files.iter().map(|(file, content)| {
        server
            .mock("GET", format!("/repos/acme/demo/git/blobs/on-base-{file}").as_str())
            .with_body(content)
            .create()
    }));
    mocks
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
        .env("CARGO_TERM_COLOR", "always")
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
    let (mut server, mocks) = server();
    let workflow = blob(&mut server, "actions/checkout@de0fac2e", 1);
    let pull = pull_request(&mut server, Matcher::Any);
    let output = update(dir.path(), &server, None, &PROPOSE);
    assert!(output.status.success(), "{}", text(&output));
    assert!(mocks[BRANCH].matched());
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
    let output = update(dir.path(), &server, None, &["--all", "--dry-run"]);
    let printed = text(&output);
    assert!(printed.contains("Would apply 2 dependency updates across 2 files."), "{printed}");
    assert!(printed.contains("also refreshes `Cargo.lock`"), "{printed}");
    assert_eq!(read(&dir, "Cargo.toml"), MANIFEST);
    let output = update(dir.path(), &server, None, &["--all"]);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("Applied 2 dependency updates across 3 files."), "{printed}");
    assert_eq!(read(&dir, "Cargo.toml"), MANIFEST.replace("1.0.0", "1.1.0"));
    assert!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
    assert!(read(&dir, ".github/workflows/ci.yml").contains("# v5"));
}

#[test]
fn a_pull_request_contains_the_refreshed_lockfile() {
    let dir = checkout();
    track(&dir, "");
    let (mut server, _mocks) = server();
    let _base = base(&mut server, &[("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)]);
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

/// A `PATH` with Git and without Cargo.
#[cfg(unix)]
fn path_with_git() -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = std::env::var_os("PATH").expect("PATH");
    let git = std::env::split_paths(&path).map(|dir| dir.join("git")).find(|git| git.is_file());
    std::os::unix::fs::symlink(git.expect("git"), dir.path().join("git")).expect("link");
    dir
}

#[cfg(unix)]
#[test]
fn a_pull_request_without_cargo_names_the_stale_lockfile() {
    let (dir, path) = (checkout(), path_with_git());
    track(&dir, "");
    let (mut server, _mocks) = server();
    let _base = base(&mut server, &[("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)]);
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let note = Matcher::Regex(String::from("`Cargo.lock`.*cargo update --workspace"));
    let pull = pull_request(&mut server, note);
    let output =
        update(dir.path(), &server, Some(path.path()), &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("Reason: `cargo` could not be run"), "{printed}");
    manifest.assert();
    pull.assert();
}

#[cfg(unix)]
#[test]
fn a_stale_manifest_alone_publishes_nothing() {
    let refreshed = format!(
        "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\n{}",
        LOCKFILE.replace("1.0.0", "1.1.0").replace(&"0".repeat(64), NEW_CHECKSUM)
    );
    let git_only = path_with_git();
    // Without cargo, and with a lockfile that has the new version already
    for (path, lockfile) in [(Some(git_only.path()), LOCKFILE), (None, refreshed.as_str())] {
        for on_base in [format!("{MANIFEST}\n"), MANIFEST.to_owned()] {
            let dir = checkout();
            fs::write(dir.path().join("Cargo.lock"), lockfile).expect("lockfile");
            track(&dir, "");
            let (mut server, mocks) = server();
            let _base = base(&mut server, &[("Cargo.toml", &on_base), ("Cargo.lock", lockfile)]);
            let is_same = on_base == MANIFEST;
            let uploads = blob(&mut server, "", usize::from(is_same));
            let _pull = pull_request(&mut server, Matcher::Any);
            let output = update(dir.path(), &server, path, &[&PROPOSE[..], &["--cargo"]].concat());
            let printed = text(&output);
            assert_eq!(output.status.success(), is_same, "{printed}");
            assert_eq!(printed.contains("'Cargo.toml' on the base branch differs"), !is_same);
            assert_eq!(mocks[BRANCH].matched(), is_same, "{printed}");
            uploads.assert();
        }
    }
}

#[test]
fn a_pull_request_leaves_an_ignored_lockfile_out() {
    let dir = checkout();
    track(&dir, "Cargo.lock\n");
    let (mut server, _mocks) = server();
    let _base = base(&mut server, &[("Cargo.toml", MANIFEST)]);
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let _pull = pull_request(&mut server, Matcher::Regex(String::from(r"1\.1\.0\\n\\n---")));
    let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("::warning::This pull request leaves `Cargo.lock` out"), "{printed}");
    manifest.assert();
}

#[test]
fn a_pull_request_needs_git_to_confirm_a_lockfile() {
    let dir = checkout();
    let (mut server, _mocks) = server();
    let _base = base(&mut server, &[("Cargo.toml", MANIFEST)]);
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let pull = pull_request(&mut server, Matcher::Regex(String::from("not update `Cargo.lock`")));
    let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("Reason: Git could not say"), "{printed}");
    manifest.assert();
    pull.assert();
}

#[test]
fn a_stale_checkout_publishes_nothing() {
    let (other_lock, other_manifest) = (format!("{LOCKFILE}\n"), format!("{MANIFEST}\n"));
    let lock = ("Cargo.lock", LOCKFILE);
    let manifest = ("Cargo.toml", MANIFEST);
    for (case, checked_out, on_base, message) in [
        ("changed base", LOCKFILE, vec![manifest, ("Cargo.lock", &other_lock)], "'Cargo.lock' on"),
        ("dirty lockfile", &other_lock, vec![manifest, lock], "'Cargo.lock' on"),
        ("new lockfile", LOCKFILE, vec![manifest], "'Cargo.lock' is not on the base branch"),
        (
            "changed manifest",
            LOCKFILE,
            vec![("Cargo.toml", &other_manifest), lock],
            "'Cargo.toml' on",
        ),
    ] {
        let dir = checkout();
        fs::write(dir.path().join("Cargo.lock"), checked_out).expect("lockfile");
        track(&dir, "");
        let (mut server, mocks) = server();
        let _base = base(&mut server, &on_base);
        let output = update(dir.path(), &server, None, &[&PROPOSE[..], &["--cargo"]].concat());
        let printed = text(&output);
        assert!(!output.status.success() && printed.contains(message), "{case}: {printed}");
        assert!(!mocks[BRANCH].matched(), "{case}: a branch was created");
    }
}

#[test]
fn a_failed_plan_changes_no_file() {
    let (server, _mocks) = server();
    for args in [&["--all", "--workflows-path", "missing"][..], &["--all"]] {
        let dir = checkout();
        if args.len() == 1 {
            // Cargo cannot find the new version of the dependency.
            fs::remove_dir_all(dir.path().join("vendor/leaf")).expect("remove dependency");
        }
        let output = update(dir.path(), &server, None, args);
        let printed = text(&output);
        assert!(!output.status.success(), "{args:?}: {printed}");
        if args.len() == 1 {
            assert!(printed.contains("cargo update failed for 'Cargo.toml'"), "{printed}");
            assert!(!printed.contains(".github-actions-maintainer-"), "{printed}");
            assert!(!printed.contains('\u{1b}'), "{printed}");
        }
        assert_eq!(read(&dir, "Cargo.toml"), MANIFEST, "{args:?}");
        assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE, "{args:?}");
        assert_eq!(read(&dir, ".github/workflows/ci.yml"), WORKFLOW, "{args:?}");
    }
}

#[test]
fn a_path_dependency_can_be_outside_the_checkout() {
    let dir = checkout();
    for (file, content) in [
        ("app/Cargo.toml", format!("{MANIFEST}leaf-tools = {{ path = \"../tools\" }}\n")),
        ("app/Cargo.lock", LOCKFILE.to_owned()),
        ("app/src/lib.rs", String::new()),
        (
            "tools/Cargo.toml",
            String::from("[package]\nname = \"leaf-tools\"\nversion = \"0.1.0\"\n"),
        ),
        ("tools/src/lib.rs", String::new()),
    ] {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        fs::write(path, content).expect(file);
    }
    let (server, _mocks) = server();
    let output = update(&dir.path().join("app"), &server, None, &["--cargo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
    let copies = fs::read_dir(dir.path()).expect("list").filter(|entry| {
        let name = entry.as_ref().expect("entry").file_name();
        name.to_string_lossy().starts_with(".github-actions-maintainer-")
    });
    assert_eq!(copies.count(), 0, "the copy is removed");
}

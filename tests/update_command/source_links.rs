//! Package sources behind a link, which Cargo looks up like the system.

use std::{fs, os::unix::fs::symlink, path::Path};

use tempfile::TempDir;

use super::{
    ABSENT, LOCKFILE, MANIFEST, NEW_CHECKSUM, SETTINGS, checkout,
    packages::{Proposal, package, propose},
    read, server,
    sources::{PACKAGED, checkout_with_packaged_dependency, offline_cargo},
    text, track, update_command,
};

/// `link` leads to `real/deep`, and so `link/../vendor` is in `real/` and not at the top.
fn move_source_behind_link(dir: &Path, settings: &str) {
    fs::create_dir_all(dir.join("real/deep")).expect("directory");
    fs::write(dir.join("real/deep/file"), "").expect("file");
    fs::rename(dir.join("vendor"), dir.join("real/vendor")).expect("source");
    fs::create_dir(dir.join("vendor")).expect("empty source");
    symlink("real/deep", dir.join("link")).expect("link");
    fs::write(dir.join(settings), linked_settings()).expect("settings");
}

fn linked_settings() -> String {
    SETTINGS.replace("\"vendor\"", "\"link/../vendor\"")
}

/// The same as without the link: an absolute home directory leads to the old manifest.
#[test]
fn an_updated_package_source_behind_a_link_must_be_in_the_copy() {
    for (home, is_found) in [("cargo-home", false), (".cargo", true)] {
        let dir = checkout_with_packaged_dependency(false);
        if home != ".cargo" {
            fs::rename(dir.path().join(".cargo"), dir.path().join(home)).expect("settings");
        }
        move_source_behind_link(dir.path(), &format!("{home}/config.toml"));
        let generated = offline_cargo(&dir, home, &["generate-lockfile"]);
        assert!(generated.status.success(), "{home}: {}", text(&generated));
        track(dir.path(), "");
        let files = ["Cargo.lock", "real/vendor/mid/Cargo.toml"];
        let before = files.map(|file| read(&dir, file));
        let (server, _mocks) = server();
        for args in [&["--cargo", "--create-pr", "--dry-run"][..], &["--cargo"]] {
            assert_eq!(files.map(|file| read(&dir, file)), before, "{home}");
            let mut command = update_command(dir.path(), &server, None, args);
            let output = command.env("CARGO_HOME", dir.path().join(home)).output().expect("run");
            let printed = text(&output);
            assert_eq!(output.status.success(), is_found || args.len() > 1, "{home}: {printed}");
            let message = "a package source in the Cargo configuration leads to";
            assert_eq!(printed.contains(message), !is_found, "{home}: {printed}");
        }
        let after = files.map(|file| read(&dir, file));
        assert_eq!([before[0] != after[0], before[1] != after[1]], [is_found; 2], "{home}");
        let metadata = offline_cargo(&dir, home, &["metadata", "--locked", "--format-version=1"]);
        assert!(metadata.status.success(), "{home}: {}", text(&metadata));
    }
}

#[test]
fn a_pull_request_needs_the_package_source_behind_a_link() {
    let other = format!("{PACKAGED}[dependencies]\n");
    for (link, packaged, message) in [
        ("-> real/deep", PACKAGED, ""),
        ("-> real/deep", &other, "'real/vendor/leaf/Cargo.toml' in a package source is not"),
        ("-> real/other", PACKAGED, "'link' is not the same link"),
    ] {
        let dir = checkout();
        move_source_behind_link(dir.path(), ".cargo/config.toml");
        track(dir.path(), "");
        let checksum = read(&dir, "real/vendor/leaf/.cargo-checksum.json");
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            (".cargo/config.toml", &linked_settings()),
            ("link", link),
            ("real/vendor/leaf/Cargo.toml", packaged),
            ("real/vendor/leaf/.cargo-checksum.json", &checksum),
            ("vendor/leaf/Cargo.toml", ABSENT),
            ("vendor/leaf/.cargo-checksum.json", ABSENT),
        ];
        let Proposal { printed, succeeded, has_branch, has_lockfile } = propose(&dir, &files);
        assert!(printed.contains(message), "{link}: {printed}");
        let is_same = message.is_empty();
        assert_eq!([succeeded, has_branch, has_lockfile], [is_same; 3], "{link}: {printed}");
    }
}

/// `projects/.cargo` leads to the home directory of Cargo in `cache/`. From the checkout in
/// `projects/app`, a relative path in there starts from `projects/`, and from elsewhere in `cache/`.
fn checkout_with_linked_home() -> TempDir {
    let dir = checkout();
    let projects = dir.path().join("projects");
    fs::create_dir_all(projects.join("app/src")).expect("directory");
    fs::create_dir(dir.path().join("cache")).expect("directory");
    for (from, to) in [
        ("Cargo.toml", "projects/app/Cargo.toml"),
        ("Cargo.lock", "projects/app/Cargo.lock"),
        ("vendor", "projects/vendor"),
        (".cargo", "cache/home"),
    ] {
        fs::rename(dir.path().join(from), dir.path().join(to)).expect(from);
    }
    fs::write(projects.join("app/src/lib.rs"), "").expect("library");
    symlink("../cache/home", projects.join(".cargo")).expect("link");
    // This workspace claims a copy next to the checkout
    let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\nresolver = \"3\"\n";
    fs::write(projects.join("Cargo.toml"), workspace).expect("workspace");
    dir
}

#[test]
fn the_temporary_directory_does_not_replace_a_source_of_a_linked_home() {
    for is_same in [true, false] {
        let dir = checkout_with_linked_home();
        if is_same {
            symlink("../projects/vendor", dir.path().join("cache/vendor")).expect("link");
        } else {
            let newer = PACKAGED.replace("1.1.0", "1.1.1");
            package(&dir, "cache/vendor/leaf", &newer);
            let checksum = read(&dir, "projects/vendor/leaf/.cargo-checksum.json");
            fs::write(dir.path().join("cache/vendor/leaf/.cargo-checksum.json"), checksum)
                .expect("checksum");
        }
        let app = dir.path().join("projects/app");
        track(&app, "");
        let (server, _mocks) = server();
        for args in [&["--cargo", "--create-pr", "--dry-run"][..], &["--cargo"]] {
            assert_eq!(read(&dir, "projects/app/Cargo.toml"), MANIFEST);
            assert_eq!(read(&dir, "projects/app/Cargo.lock"), LOCKFILE);
            let mut command = update_command(&app, &server, None, args);
            let home = dir.path().join("cache/home");
            let output = command.env("CARGO_HOME", home).output().expect("run");
            let printed = text(&output);
            assert_eq!(output.status.success(), is_same || args.len() > 1, "{printed}");
            assert_eq!(
                printed.contains("temporary directory would not use"),
                !is_same,
                "{printed}"
            );
        }
        let lockfile = read(&dir, "projects/app/Cargo.lock");
        assert_eq!(lockfile.contains(NEW_CHECKSUM), is_same, "{lockfile}");
        assert_eq!(read(&dir, "projects/app/Cargo.toml") != MANIFEST, is_same);
    }
}

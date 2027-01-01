//! A package source in the checkout can have manifests that change with the others.

use std::{
    fs,
    process::{Command, Output},
};

use tempfile::TempDir;

use super::{MANIFEST, checkout, read, server, text, track, update_command};

/// A checkout whose package source has a package `mid` that needs exactly `leaf` 1.0.0, in its
/// own manifest or as the workspace says.
fn checkout_with_packaged_dependency(is_inherited: bool) -> TempDir {
    let dir = checkout();
    let pin = "leaf = \"=1.0.0\"\n";
    let (workspace, packaged) = if is_inherited {
        (format!("\n[workspace.dependencies]\n{pin}"), "leaf.workspace = true\n")
    } else {
        (String::new(), pin)
    };
    let manifest = MANIFEST.replace("leaf = \"1.0.0\"", "mid = \"=1.0.0\"");
    let manifest = format!("{manifest}\n[workspace]\n{workspace}");
    fs::write(dir.path().join("Cargo.toml"), manifest).expect("manifest");
    let package = |name: &str| format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\n");
    for (place, manifest) in [
        ("leaf-1.0.0", package("leaf")),
        ("mid", format!("{}\n[dependencies]\n{packaged}", package("mid"))),
    ] {
        let place = dir.path().join("vendor").join(place);
        fs::create_dir_all(place.join("src")).expect("directory");
        fs::write(place.join("src/lib.rs"), "").expect("library");
        fs::write(place.join("Cargo.toml"), manifest).expect("manifest");
        fs::write(place.join(".cargo-checksum.json"), r#"{"files":{},"package":null}"#)
            .expect("checksum");
    }
    dir
}

const VERSIONS: &str = r#"{"crate":{"id":"mid","name":"mid","max_version":"1.0.0","max_stable_version":"1.0.0","newest_version":"1.0.0"}}"#;

fn offline_cargo(dir: &TempDir, home: &str, args: &[&str]) -> Output {
    let mut cargo = Command::new("cargo");
    cargo.args(args).arg("--offline").current_dir(dir.path());
    cargo.env("CARGO_HOME", dir.path().join(home)).output().expect("cargo")
}

/// With an absolute home directory, Cargo reads the package source in the checkout and not the
/// updated one in the copy.
#[test]
fn an_updated_package_source_must_be_in_the_copy() {
    for (is_inherited, home, is_found) in [
        (false, "cargo-home", false),
        (true, "cargo-home", false),
        (false, ".cargo", true),
        (true, ".cargo", true),
    ] {
        let case = format!("{home}, inherited: {is_inherited}");
        let dir = checkout_with_packaged_dependency(is_inherited);
        if home != ".cargo" {
            fs::rename(dir.path().join(".cargo"), dir.path().join(home)).expect("settings");
        }
        assert!(offline_cargo(&dir, home, &["generate-lockfile"]).status.success(), "{case}");
        track(dir.path(), "");
        let files = ["Cargo.toml", "Cargo.lock", "vendor/mid/Cargo.toml"];
        let before = files.map(|file| read(&dir, file));

        let (mut server, _mocks) = server();
        let _mid = server.mock("GET", "/crates/mid").with_body(VERSIONS).create();
        let run = |args: &[&str]| {
            let mut command = update_command(dir.path(), &server, None, args);
            let output = command.env("CARGO_HOME", dir.path().join(home)).output().expect("run");
            (output.status.success(), text(&output))
        };
        let message = "a package source in the Cargo configuration leads to";
        let (succeeded, printed) = run(&["--cargo", "--create-pr", "--dry-run"]);
        assert!(succeeded, "{case}: {printed}");
        assert_eq!(printed.contains("would not update `Cargo.lock`"), !is_found, "{printed}");
        assert_eq!(printed.contains(message), !is_found, "{case}: {printed}");

        let (succeeded, printed) = run(&["--cargo"]);
        assert_eq!(succeeded, is_found, "{case}: {printed}");
        assert_eq!(printed.contains(message), !is_found, "{case}: {printed}");
        let after = files.map(|file| read(&dir, file));
        assert_eq!(before[1] != after[1], is_found, "{case}");
        assert_eq!(before != after, is_found, "{case}");
        let metadata = offline_cargo(&dir, home, &["metadata", "--locked", "--format-version=1"]);
        assert!(metadata.status.success(), "{case}: {}", text(&metadata));
    }
}

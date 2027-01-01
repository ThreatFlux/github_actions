//! Path dependencies and workspaces. The lockfile has to fit the manifests that are written.

use std::{fs, path::PathBuf};

use tempfile::TempDir;

use super::{
    LOCKFILE, MANIFEST, NEW_CHECKSUM, checkout, read, server, text, track, update_command,
};

const MEMBER: &str = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

fn package(dir: &TempDir, place: &str, manifest: &str) {
    let directory = dir.path().join(place);
    fs::create_dir_all(directory.join("src")).expect("directory");
    fs::write(directory.join("src/lib.rs"), "").expect("library");
    fs::write(directory.join("Cargo.toml"), manifest).expect("manifest");
}

/// A project in `app/` with the package `app/member`, where `leaf` can go to 1.1.0. Both
/// versions of `leaf` are there, so an old manifest resolves as well.
fn checkout_with_member() -> TempDir {
    let dir = checkout();
    let app = dir.path().join("app");
    fs::create_dir(&app).expect("directory");
    fs::create_dir(dir.path().join("home")).expect("directory");
    for name in ["Cargo.lock", ".cargo", "vendor"] {
        fs::rename(dir.path().join(name), app.join(name)).expect(name);
    }
    fs::remove_file(dir.path().join("Cargo.toml")).expect("remove manifest");
    let old = "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\nedition = \"2024\"\n";
    package(&dir, "app/vendor/leaf-1.0.0", old);
    let checksum = read(&dir, "app/vendor/leaf/.cargo-checksum.json").replace('1', "0");
    fs::write(app.join("vendor/leaf-1.0.0/.cargo-checksum.json"), checksum).expect("checksum");
    package(&dir, "app/member", &format!("{MEMBER}[dependencies]\nleaf = \"=1.0.0\"\n"));
    dir
}

/// Let `app` use its member in one of several ways.
fn depend_on_member(dir: &TempDir, case: &str) {
    let member = dir.path().join("app/member").canonicalize().expect("canonical path");
    let member = toml_path(&member);
    let (mut dependency, mut more) = (String::from("{ path = \"member\" }"), String::new());
    match case {
        "absolute" => dependency = format!("{{ path = {member} }}"),
        "patch" => {
            dependency = String::from("\"0.1.0\"");
            more = format!("[patch.crates-io]\nmember = {{ path = {member} }}\n");
        }
        "override" => {
            let settings = format!("paths = [{member}]\n{}", read(dir, "app/.cargo/config.toml"));
            fs::write(dir.path().join("app/.cargo/config.toml"), settings).expect("configuration");
        }
        "above" | "home" => {
            dependency = String::from("\"0.1.0\"");
            let (place, file) =
                if case == "above" { (".cargo", "config.toml") } else { ("home", "patch.toml") };
            fs::create_dir_all(dir.path().join(place)).expect("directory");
            let patch = format!("[patch.crates-io]\nmember = {{ path = {member} }}\n");
            fs::write(dir.path().join(place).join(file), patch).expect("configuration");
            fs::write(
                dir.path().join("home/config.toml"),
                "include = [{ path = \"patch.toml\", optional = true }]\n",
            )
            .expect("configuration");
        }
        "home inside" | "relative home" | "project home" => {
            dependency = String::from("\"0.1.0\"");
            let home = if case == "project home" { "app/.cargo" } else { "app/cargo-home" };
            fs::create_dir_all(dir.path().join(home)).expect("directory");
            let patch = "[patch.crates-io]\nmember = { path = \"member\" }\n";
            let settings = read(dir, "app/.cargo/config.toml") + patch;
            fs::write(dir.path().join(home).join("config.toml"), settings).expect("configuration");
        }
        "outside" => {
            dependency = String::from("{ path = \"../outside\", package = \"outside\" }");
            let back = "[dependencies]\nmember = { path = \"../app/member\" }\n";
            package(dir, "outside", &(MEMBER.replace("member", "outside") + back));
        }
        _ => {}
    }
    let manifest = MANIFEST.replace("leaf = \"1.0.0\"", &format!("member = {dependency}"));
    package(dir, "app", &format!("{manifest}{more}[workspace]\n"));
}

/// Only the copy of the checkout has the new manifest of the member, and these paths do not
/// lead there.
#[test]
fn a_path_back_to_the_checkout_stops_the_update() {
    for (case, is_found) in [
        ("relative", true),
        ("absolute", false),
        ("patch", false),
        ("override", false),
        ("above", false),
        ("home", false),
        ("home inside", false),
        ("relative home", false),
        // The copy has this configuration too, and it comes before the one in Cargo's home
        ("project home", true),
        ("outside", false),
    ] {
        let dir = checkout_with_member();
        depend_on_member(&dir, case);
        let app = dir.path().join("app");
        track(&app, "");
        let home = match case {
            "home inside" => app.join("cargo-home"),
            "relative home" => PathBuf::from("cargo-home"),
            "project home" => app.join(".cargo"),
            _ => dir.path().join("home"),
        };
        let (mut server, _mocks) = server();
        let body = r#"{"crate":{"id":"member","name":"member","max_version":"0.1.0","max_stable_version":"0.1.0","newest_version":"0.1.0"}}"#;
        let _member = server.mock("GET", "/crates/member").with_body(body).create();
        let run = |args: &[&str]| {
            let output = update_command(&app, &server, None, args)
                .env("CARGO_HOME", &home)
                .output()
                .expect("run");
            (output.status.success(), text(&output))
        };
        let (_, printed) = run(&["--cargo", "--create-pr", "--dry-run"]);
        let is_stale = printed.contains("would not update `Cargo.lock`");
        assert_eq!(is_stale, !is_found, "{case}: {printed}");
        let (succeeded, printed) = run(&["--cargo"]);
        assert_eq!(succeeded, is_found, "{case}: {printed}");
        assert_eq!(printed.contains("and not to its copy"), !is_found, "{case}: {printed}");
        let version = if is_found { "=1.1.0" } else { "=1.0.0" };
        assert!(read(&dir, "app/member/Cargo.toml").contains(version), "{case}");
        assert_eq!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM), is_found, "{case}");
        assert!(is_found || read(&dir, "app/Cargo.lock") == LOCKFILE, "{case}");
    }
}

fn toml_path(path: &std::path::Path) -> String {
    let path = path.display().to_string();
    format!("'{}'", path.strip_prefix(r"\\?\").unwrap_or(&path))
}

/// Cargo reads only the lockfile next to the manifest of the workspace.
#[test]
fn a_leftover_lockfile_of_a_member_stays() {
    for has_lockfile in [true, false] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::write(dir.path().join("member/Cargo.lock"), LOCKFILE).expect("lockfile");
        let workspace = format!("{MANIFEST}[workspace]\nmembers = [\"member\"]\n");
        fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        if !has_lockfile {
            fs::remove_file(dir.path().join("Cargo.lock")).expect("remove lockfile");
        }
        let (server, _mocks) = server();
        let output = update_command(dir.path(), &server, None, &["--cargo"]).output().expect("run");
        assert!(output.status.success(), "{}", text(&output));
        assert_eq!(read(&dir, "member/Cargo.lock"), LOCKFILE);
        assert!(read(&dir, "Cargo.toml").contains("1.1.0"));
        assert_eq!(dir.path().join("Cargo.lock").exists(), has_lockfile);
        assert!(!has_lockfile || read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
    }
}

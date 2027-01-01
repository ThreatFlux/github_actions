//! Path dependencies and workspaces. The lockfile has to fit the manifests that are written.

use std::fs;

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

/// Update in `app/`, which depends on a package next to it. That one is either `app/member`,
/// or depends on it, so only the copy of `app` has the new version of its manifest.
#[test]
fn a_path_back_to_the_checkout_stops_the_update() {
    let leaf = "[dependencies]\nleaf = \"=1.0.0\"\n";
    for (case, is_found) in [
        ("relative", true),
        ("absolute", false),
        ("patch", false),
        ("override", false),
        ("outside", false),
    ] {
        let dir = checkout();
        let app = dir.path().join("app");
        fs::create_dir(&app).expect("directory");
        for name in ["Cargo.lock", ".cargo", "vendor"] {
            fs::rename(dir.path().join(name), app.join(name)).expect(name);
        }
        fs::remove_file(dir.path().join("Cargo.toml")).expect("remove manifest");
        // Both versions are there, so the wrong manifest resolves as well
        let old = "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\nedition = \"2024\"\n";
        package(&dir, "app/vendor/leaf-1.0.0", old);
        let checksum = read(&dir, "app/vendor/leaf/.cargo-checksum.json").replace('1', "0");
        fs::write(app.join("vendor/leaf-1.0.0/.cargo-checksum.json"), checksum).expect("checksum");
        package(&dir, "app/member", &format!("{MEMBER}{leaf}"));
        let member = app.join("member").canonicalize().expect("canonical path");
        let member = toml_path(&member);
        let (dependency, more) = match case {
            "relative" => (String::from("{ path = \"member\" }"), String::new()),
            "absolute" => (format!("{{ path = {member} }}"), String::new()),
            "patch" => (
                String::from("\"0.1.0\""),
                format!("[patch.crates-io]\nmember = {{ path = {member} }}\n"),
            ),
            "override" => {
                let settings = read(&dir, "app/.cargo/config.toml");
                fs::write(
                    app.join(".cargo/config.toml"),
                    format!("paths = [{member}]\n{settings}"),
                )
                .expect("configuration");
                (String::from("{ path = \"member\" }"), String::new())
            }
            _ => {
                let manifest = MEMBER.replace("member", "outside");
                let back = "[dependencies]\nmember = { path = \"../app/member\" }\n";
                package(&dir, "outside", &format!("{manifest}{back}"));
                (String::from("{ path = \"../outside\", package = \"outside\" }"), String::new())
            }
        };
        let manifest = MANIFEST.replace("leaf = \"1.0.0\"", &format!("member = {dependency}"));
        let manifest = format!("{manifest}{more}[workspace]\n");
        package(&dir, "app", &manifest);
        track(&app, "");
        let lockfile = read(&dir, "app/Cargo.lock");

        let (mut server, _mocks) = server();
        let body = r#"{"crate":{"id":"member","name":"member","max_version":"0.1.0","max_stable_version":"0.1.0","newest_version":"0.1.0"}}"#;
        let _member = server.mock("GET", "/crates/member").with_body(body).create();
        let run = |args: &[&str]| {
            let output = update_command(&app, &server, None, args).output().expect("run");
            (output.status.success(), text(&output))
        };
        let (_, printed) = run(&["--cargo", "--create-pr", "--dry-run"]);
        assert_eq!(
            printed.contains("would not update `Cargo.lock`"),
            !is_found,
            "{case}: {printed}"
        );
        let (succeeded, printed) = run(&["--cargo"]);
        assert_eq!(succeeded, is_found, "{case}: {printed}");
        if is_found {
            assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM), "{case}");
            continue;
        }
        assert!(printed.contains("and not to its copy"), "{case}: {printed}");
        assert!(read(&dir, "app/member/Cargo.toml").contains("=1.0.0"), "{case}");
        assert_eq!(read(&dir, "app/Cargo.lock"), lockfile, "{case}");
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

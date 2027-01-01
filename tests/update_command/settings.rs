//! The Cargo configuration in and above the checkout applies to the refresh of its
//! lockfiles, also where another source has the version.

use std::fs;

use mockito::{Matcher, ServerGuard};
use tempfile::TempDir;

use super::{
    LOCKFILE, MANIFEST, NEW_CHECKSUM, PROPOSE, base, blob, checkout, pull_request, read, server,
    text, track, update_command,
};

/// A project in `app/` that takes its dependency from the configuration in the directory
/// above, where the new version is missing. Cargo's home names a source that has it.
fn checkout_below_settings() -> TempDir {
    let dir = checkout();
    for (from, to) in [("Cargo.toml", "app/Cargo.toml"), ("Cargo.lock", "app/Cargo.lock")] {
        fs::create_dir_all(dir.path().join("app/src")).expect("directory");
        fs::rename(dir.path().join(from), dir.path().join(to)).expect(to);
    }
    fs::write(dir.path().join("app/src/lib.rs"), "").expect("library");
    fs::create_dir_all(dir.path().join("home")).expect("directory");
    fs::rename(dir.path().join("vendor"), dir.path().join("home/vendor")).expect("source");
    fs::create_dir_all(dir.path().join("vendor")).expect("empty source");
    let source = dir.path().join("home/vendor");
    let settings = format!(
        "[source.crates-io]\nreplace-with = \"other\"\n[source.other]\ndirectory = '{}'\n",
        source.display()
    );
    fs::write(dir.path().join("home/config.toml"), settings).expect("configuration");
    dir
}

/// Apply cargo updates in `app/`. Returns whether it succeeded, and what it printed.
fn update_app(dir: &TempDir, server: &ServerGuard) -> (bool, String) {
    update_app_with(dir, server, &["--cargo"])
}

fn update_app_with(dir: &TempDir, server: &ServerGuard, args: &[&str]) -> (bool, String) {
    let output = update_command(&dir.path().join("app"), server, None, args)
        .env("CARGO_HOME", dir.path().join("home"))
        .output()
        .expect("run the command");
    (output.status.success(), text(&output))
}

#[test]
fn a_missing_version_is_not_taken_from_another_source() {
    let dir = checkout_below_settings();
    let (server, _mocks) = server();
    let (succeeded, printed) = update_app(&dir, &server);
    assert!(!succeeded, "{printed}");
    assert!(printed.contains("no matching package named `leaf` found"), "{printed}");
    assert!(!printed.contains("temporary directory"), "{printed}");
    assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
    assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);

    // Without the configuration above, the other source is the one that the checkout uses
    fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
    let (succeeded, printed) = update_app(&dir, &server);
    assert!(succeeded, "{printed}");
    assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
}

#[test]
fn a_checkout_can_be_excluded_from_a_workspace_above() {
    let dir = checkout_below_settings();
    let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\nresolver = \"3\"\n";
    fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
    let (server, _mocks) = server();
    // The temporary directory would not have the configuration
    let (succeeded, printed) = update_app(&dir, &server);
    assert!(!succeeded, "{printed}");
    assert!(printed.contains("temporary directory would not use"), "{printed}");
    assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);

    fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
    let (succeeded, printed) = update_app(&dir, &server);
    assert!(succeeded, "{printed}");
    assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
}

/// The configuration is a link in `app/.cargo`, or that directory is one. It leads to a
/// directory outside the checkout or inside, which also has a Rust file.
#[cfg(unix)]
#[test]
fn linked_settings_of_the_checkout_apply() {
    use std::os::unix::fs::symlink;

    for (is_directory, place) in
        [(false, "shared"), (false, "app/shared"), (true, "shared"), (true, "app/shared")]
    {
        let dir = checkout_below_settings();
        let (shared, link) = (dir.path().join(place), dir.path().join("app/.cargo"));
        fs::rename(dir.path().join(".cargo"), &shared).expect("move configuration");
        fs::write(shared.join("helper.rs"), "").expect("Rust file");
        let settings = fs::read_to_string(shared.join("config.toml")).expect("configuration");
        let vendor = dir.path().join("vendor").display().to_string();
        // Cargo says nothing if an optional file is missing
        let include = "include = [{ path = \"source.toml\", optional = true }]\n";
        fs::write(shared.join("config.toml"), include).expect("configuration");
        let source = if is_directory { &shared } else { &link };
        let link = if is_directory {
            symlink(&shared, &link).expect("link");
            link.clone()
        } else {
            fs::create_dir(&link).expect("directory");
            symlink(shared.join("config.toml"), link.join("config.toml")).expect("link");
            link.join("config.toml")
        };
        fs::write(source.join("source.toml"), settings.replace("vendor", &vendor)).expect("source");

        let (server, _mocks) = server();
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(!succeeded, "{place}: {printed}");
        assert!(printed.contains("no matching package named `leaf` found"), "{printed}");
        assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);

        fs::remove_file(link).expect("remove link");
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(succeeded, "{printed}");
        assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
    }
}

#[test]
fn included_settings_of_the_checkout_apply() {
    // Manifests are not looked for in `target` and `node_modules`
    for included in [
        "source.toml",
        "../settings/source.toml",
        "../target/source.toml",
        "../settings/node_modules/source.toml",
    ] {
        let dir = checkout_below_settings();
        let app = dir.path().join("app/.cargo");
        fs::rename(dir.path().join(".cargo"), &app).expect("move configuration");
        fs::create_dir_all(app.join(included).parent().expect("parent")).expect("directory");
        let vendor = dir.path().join("vendor").display().to_string().replace('\\', "/");
        let source = read(&dir, "app/.cargo/config.toml").replace("vendor", &vendor);
        fs::write(app.join(included), source).expect("source");
        let include = format!("include = [{{ path = \"{included}\", optional = true }}]\n");
        fs::write(app.join("config.toml"), include).expect("configuration");
        let (server, _mocks) = server();
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(!succeeded, "{included}: {printed}");
        assert!(printed.contains("no matching package named `leaf` found"), "{printed}");
        assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);
    }
}

/// Cargo says nothing if an optional file or the path of an override is missing.
#[test]
fn settings_that_a_copy_does_not_find_stop_the_update() {
    for (settings, place, is_below_workspace) in [
        ("include = [{ path = \"../.git/source.toml\", optional = true }]", ".git", false),
        ("paths = [\".git/source.toml\"]", ".git", false),
        // The copy is in the temporary directory then
        ("include = [{ path = \"../../other/source.toml\", optional = true }]", "../other", true),
        ("paths = [\"../other/source.toml\"]", "../other", true),
    ] {
        let dir = checkout_below_settings();
        let app = dir.path().join("app");
        fs::rename(dir.path().join(".cargo"), app.join(".cargo")).expect("move configuration");
        fs::create_dir_all(app.join(place)).expect("directory");
        fs::write(app.join(place).join("source.toml"), "").expect("source");
        fs::write(app.join(".cargo/config.toml"), settings).expect("configuration");
        if is_below_workspace {
            let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\nresolver = \"3\"\n";
            fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        }
        let (server, _mocks) = server();
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(!succeeded, "{settings}: {printed}");
        assert!(printed.contains("source.toml', which a copy of the checkout"), "{printed}");
        assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);
    }
}

#[test]
fn a_package_source_can_be_in_the_target_directory() {
    let dir = checkout();
    fs::create_dir(dir.path().join("target")).expect("directory");
    fs::rename(dir.path().join("vendor"), dir.path().join("target/vendor")).expect("source");
    let settings = read(&dir, ".cargo/config.toml").replace("vendor", "target/vendor");
    fs::write(dir.path().join(".cargo/config.toml"), settings).expect("configuration");
    let (server, _mocks) = server();
    let output = update_command(dir.path(), &server, None, &["--cargo"]).output().expect("run");
    assert!(output.status.success(), "{}", text(&output));
    assert!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
}

/// A workspace whose member is a link to a directory, inside the checkout or outside.
#[cfg(unix)]
#[test]
fn a_linked_package_is_found() {
    for target in ["../packages/member", "../../member"] {
        let dir = checkout_below_settings();
        fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
        let app = dir.path().join("app");
        let member = app.join("members").join(target);
        fs::create_dir_all(app.join("members")).expect("directory");
        fs::create_dir_all(app.join("packages")).expect("directory");
        fs::create_dir_all(member.join("src")).expect("directory");
        fs::write(member.join("src/lib.rs"), "").expect("library");
        let manifest = "[package]\nname = \"member\"\nversion = \"0.1.0\"\n";
        fs::write(member.join("Cargo.toml"), manifest).expect("manifest");
        std::os::unix::fs::symlink(target, app.join("members/linked")).expect("link");
        let workspace = format!("{MANIFEST}\n[workspace]\nmembers = [\"members/linked\"]\n");
        fs::write(app.join("Cargo.toml"), workspace).expect("workspace");

        let (server, _mocks) = server();
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(succeeded, "{target}: {printed}");
        let lockfile = read(&dir, "app/Cargo.lock");
        assert!(lockfile.contains(NEW_CHECKSUM) && lockfile.contains("\"member\""), "{lockfile}");
    }
}

#[test]
fn a_pull_request_with_a_missing_version_names_the_reason() {
    let dir = checkout_below_settings();
    track(&dir.path().join("app"), "");
    let (mut server, _mocks) = server();
    let _base = base(&mut server, &[("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)]);
    let manifest = blob(&mut server, r#"leaf = \\"1\.1\.0"#, 1);
    let lockfile = blob(&mut server, "name = .{1,2}leaf", 0);
    let note = Matcher::AllOf(
        ["does not update `Cargo.lock`", "The warning in the log .*correct the version or the"]
            .map(|text| Matcher::Regex(text.to_owned()))
            .into(),
    );
    let pull = pull_request(&mut server, note);
    let (succeeded, printed) =
        update_app_with(&dir, &server, &[&PROPOSE[..], &["--cargo"]].concat());
    // Applying the same update is an error, see above
    assert!(succeeded, "{printed}");
    assert!(printed.contains("::warning::This pull request does not update"), "{printed}");
    assert!(printed.contains("no matching package named `leaf` found"), "{printed}");
    manifest.assert();
    lockfile.assert();
    pull.assert();
    assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
}

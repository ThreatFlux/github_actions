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

/// The workspace above claims a copy next to the checkout. From the temporary directory, the
/// same relative path leads to another package.
#[test]
fn the_temporary_directory_does_not_replace_a_package() {
    for (case, has_other) in [("dependency", true), ("patch", true), ("dependency", false)] {
        let dir = checkout_below_settings();
        let workspace = "[workspace]\nmembers = []\nexclude = [\"app\", \"tools\"]\n";
        fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
        let temporary = tempfile::tempdir().expect("tempdir");
        for (place, version) in [(dir.path(), "0.1.0"), (temporary.path(), "0.2.0")] {
            if place == temporary.path() && !has_other {
                continue;
            }
            let manifest = format!("[package]\nname = \"tools\"\nversion = \"{version}\"\n");
            fs::create_dir_all(place.join("tools/src")).expect("directory");
            fs::write(place.join("tools/src/lib.rs"), "").expect("library");
            fs::write(place.join("tools/Cargo.toml"), manifest).expect("manifest");
        }
        let mut manifest = MANIFEST.to_owned();
        if case == "patch" {
            let patch = "[patch.crates-io]\ntools = { path = \"../tools\" }\n";
            fs::create_dir_all(dir.path().join("app/.cargo")).expect("directory");
            fs::write(dir.path().join("app/.cargo/config.toml"), patch).expect("configuration");
            manifest += "tools = \"*\"\n";
        } else {
            manifest += "tools = { path = \"../tools\" }\n";
        }
        fs::write(dir.path().join("app/Cargo.toml"), &manifest).expect("manifest");
        let (mut server, _mocks) = server();
        let body = r#"{"crate":{"id":"tools","name":"tools","max_version":"0.2.0","max_stable_version":"0.2.0","newest_version":"0.2.0"}}"#;
        let _tools = server.mock("GET", "/crates/tools").with_body(body).create();
        let output = update_command(&dir.path().join("app"), &server, None, &["--cargo"])
            .env("CARGO_HOME", dir.path().join("home"))
            .env("TMPDIR", temporary.path())
            .env("TMP", temporary.path())
            .output()
            .expect("run");
        let printed = text(&output);
        assert!(!output.status.success(), "{case}: {printed}");
        let reason = match (case, has_other) {
            ("patch", _) => "which a copy of the checkout does not have",
            (_, true) => "which the checkout does not",
            _ => "a copy next to the checkout failed",
        };
        assert!(printed.contains(reason), "{case}: {printed}");
        assert_eq!(read(&dir, "app/Cargo.toml"), manifest, "{case}");
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE, "{case}");
    }
}

/// The same with the source of all packages. The one next to the checkout has no new version.
#[test]
fn the_temporary_directory_does_not_replace_a_source() {
    for kind in ["directory", "local-registry"] {
        let dir = checkout_below_settings();
        let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\n";
        fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
        fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
        let settings = format!(
            "[source.crates-io]\nreplace-with = \"other\"\n[source.other]\n{kind} = \"../vendor\"\n"
        );
        fs::create_dir_all(dir.path().join("app/.cargo")).expect("directory");
        fs::write(dir.path().join("app/.cargo/config.toml"), settings).expect("configuration");
        let temporary = tempfile::tempdir().expect("tempdir");
        fs::rename(dir.path().join("home/vendor"), temporary.path().join("vendor"))
            .expect("source");
        fs::write(dir.path().join("home/config.toml"), "").expect("configuration");
        let (server, _mocks) = server();
        let output = update_command(&dir.path().join("app"), &server, None, &["--cargo"])
            .env("CARGO_HOME", dir.path().join("home"))
            .env("TMPDIR", temporary.path())
            .env("TMP", temporary.path())
            .output()
            .expect("run");
        let printed = text(&output);
        assert!(!output.status.success(), "{kind}: {printed}");
        let reason = "names '../vendor', which a copy of the checkout does not have";
        assert!(printed.contains(reason), "{kind}: {printed}");
        assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST, "{kind}");
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE, "{kind}");
    }
}

/// Next to the checkout and in it, the new version is missing. Settings above the temporary
/// directory name a source that has it.
#[test]
fn settings_above_the_temporary_directory_stop_the_update() {
    let dir = checkout_below_settings();
    let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\n";
    fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
    fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove configuration");
    let temporary = tempfile::tempdir().expect("tempdir");
    let settings = read(&dir, "home/config.toml");
    fs::create_dir(temporary.path().join(".cargo")).expect("directory");
    fs::write(temporary.path().join(".cargo/config.toml"), &settings).expect("configuration");
    let empty = dir.path().join("vendor").display().to_string();
    let source = dir.path().join("home/vendor").display().to_string();
    fs::write(dir.path().join("home/config.toml"), settings.replace(&source, &empty))
        .expect("configuration");
    let (server, _mocks) = server();
    let output = update_command(&dir.path().join("app"), &server, None, &["--cargo"])
        .env("CARGO_HOME", dir.path().join("home"))
        .env("TMPDIR", temporary.path())
        .env("TMP", temporary.path())
        .output()
        .expect("run");
    let printed = text(&output);
    assert!(!output.status.success(), "{printed}");
    assert!(printed.contains("which the checkout does not"), "{printed}");
    assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
    assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);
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

/// Cargo reads `config` and not `config.toml` if both are there, and nothing from the
/// configuration of a project next to this one.
#[test]
fn settings_that_cargo_does_not_read_do_not_stop_the_update() {
    for unused in ["app/.cargo/config.toml", "app/tools/other/.cargo/config.toml"] {
        let dir = checkout_below_settings();
        fs::remove_dir_all(dir.path().join(".cargo")).expect("remove configuration");
        fs::create_dir_all(dir.path().join("app/.cargo")).expect("directory");
        let used = "include = [\"other.toml\"]\n";
        fs::write(dir.path().join("app/.cargo/config"), used).expect("configuration");
        fs::write(dir.path().join("app/.cargo/other.toml"), "").expect("configuration");
        let unused = dir.path().join(unused);
        let directory = unused.parent().expect("parent").to_path_buf();
        fs::create_dir_all(&directory).expect("directory");
        fs::create_dir_all(directory.join("../.git")).expect("directory");
        fs::write(directory.join("../.git/source.toml"), "").expect("source");
        let include = "include = [{ path = \"../.git/source.toml\", optional = true }]\n";
        fs::write(&unused, include).expect("configuration");
        let (server, _mocks) = server();
        let (succeeded, printed) = update_app(&dir, &server);
        assert!(succeeded, "{}: {printed}", unused.display());
        assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
    }
}

/// Cargo can have another place for the lockfile, also that of the checkout itself.
#[test]
fn planning_does_not_write_the_lockfile_that_cargo_is_set_to() {
    for (in_environment, has_version) in
        [(true, true), (true, false), (false, true), (false, false)]
    {
        let dir = checkout();
        track(dir.path(), "");
        let lockfile = dir.path().join("Cargo.lock");
        let settings = dir.path().join(".cargo/config.toml");
        if !in_environment {
            let more = format!("[resolver]\nlockfile-path = '{}'\n", lockfile.display());
            fs::write(&settings, read(&dir, ".cargo/config.toml") + &more).expect("configuration");
        }
        if !has_version {
            fs::remove_dir_all(dir.path().join("vendor/leaf")).expect("remove version");
        }
        let (server, _mocks) = server();
        let run = |args: &[&str]| {
            let mut command = update_command(dir.path(), &server, None, args);
            if in_environment {
                command.env("CARGO_RESOLVER_LOCKFILE_PATH", &lockfile);
            }
            let output = command.output().expect("run the command");
            (output.status.success(), text(&output))
        };
        let (succeeded, printed) = run(&["--cargo", "--create-pr", "--dry-run"]);
        assert!(succeeded, "{printed}");
        let files = if has_version { "across 2 files" } else { "across 1 files" };
        assert!(printed.contains(files), "{printed}");
        assert_eq!(read(&dir, "Cargo.toml"), MANIFEST);
        assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE);

        let (succeeded, printed) = run(&["--cargo"]);
        assert_eq!(succeeded, has_version, "{printed}");
        assert_eq!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM), has_version);
        assert!(has_version || read(&dir, "Cargo.lock") == LOCKFILE);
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

/// A local registry has an index and packages that are not in directories of their own.
#[test]
fn a_local_registry_in_the_checkout_is_found() {
    for is_included in [false, true] {
        let dir = checkout();
        let index = dir.path().join("registry/index/le/af");
        fs::create_dir_all(&index).expect("directory");
        fs::write(dir.path().join("registry/leaf-1.1.0.crate"), "").expect("package");
        let entry = format!(
            "{{\"name\":\"leaf\",\"vers\":\"1.1.0\",\"deps\":[],\"cksum\":\"{NEW_CHECKSUM}\",\"features\":{{}},\"yanked\":false}}\n"
        );
        fs::write(index.join("leaf"), entry).expect("index");
        let mut settings = read(&dir, ".cargo/config.toml")
            .replace("directory = \"vendor\"", "local-registry = \"registry\"");
        if is_included {
            fs::write(dir.path().join(".cargo/source.toml"), settings).expect("configuration");
            settings = String::from("include = [\"source.toml\"]\n");
        }
        fs::write(dir.path().join(".cargo/config.toml"), settings).expect("configuration");
        track(dir.path(), "");
        let (server, _mocks) = server();
        for args in [&["--cargo", "--create-pr", "--dry-run"][..], &["--cargo"]] {
            assert_eq!(read(&dir, "Cargo.lock"), LOCKFILE);
            let output = update_command(dir.path(), &server, None, args).output().expect("run");
            assert!(output.status.success(), "{}", text(&output));
            assert!(text(&output).contains("across 2 files"), "{}", text(&output));
        }
        assert!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM));
    }
}

/// Cargo reads the configuration in its home directory everywhere, also if that is a link.
#[cfg(unix)]
#[test]
fn a_linked_cargo_home_above_allows_the_temporary_directory() {
    let dir = checkout_below_settings();
    let link = dir.path().join(".cargo");
    fs::remove_dir_all(&link).expect("remove configuration");
    std::os::unix::fs::symlink("home", &link).expect("link");
    let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\nresolver = \"3\"\n";
    fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
    let (server, _mocks) = server();
    for home in [".cargo", "home"] {
        fs::write(dir.path().join("app/Cargo.toml"), MANIFEST).expect("manifest");
        fs::write(dir.path().join("app/Cargo.lock"), LOCKFILE).expect("lockfile");
        let output = update_command(&dir.path().join("app"), &server, None, &["--cargo"])
            .env("CARGO_HOME", dir.path().join(home))
            .output()
            .expect("run the command");
        assert!(output.status.success(), "{home}: {}", text(&output));
        assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
    }
}

/// The workspace above claims a copy next to the checkout, so this one is in the temporary
/// directory, which is a part of the checkout.
#[test]
fn the_temporary_directory_can_be_in_the_checkout() {
    let dir = checkout_below_settings();
    fs::remove_dir_all(dir.path().join(".cargo")).expect("remove configuration");
    let workspace = "[workspace]\nmembers = []\nexclude = [\"app\"]\nresolver = \"3\"\n";
    fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
    let (app, temporary) = (dir.path().join("app"), dir.path().join("app/tmp"));
    track(&app, "tmp");
    fs::create_dir(&temporary).expect("directory");
    fs::write(temporary.join("other"), "").expect("file");
    let (server, _mocks) = server();
    for args in [&["--cargo", "--create-pr", "--dry-run"][..], &["--cargo"]] {
        assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
        assert_eq!(read(&dir, "app/Cargo.lock"), LOCKFILE);
        let output = update_command(&app, &server, None, args)
            .env("CARGO_HOME", dir.path().join("home"))
            .envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, &temporary)))
            .output()
            .expect("run the command");
        assert!(output.status.success(), "{}", text(&output));
        assert!(text(&output).contains("across 2 files"), "{}", text(&output));
        assert_eq!(fs::read_dir(&temporary).expect("directory").count(), 1);
    }
    assert!(read(&dir, "app/Cargo.lock").contains(NEW_CHECKSUM));
}

#[cfg(unix)]
#[test]
fn a_preview_works_with_read_only_files() {
    use std::os::unix::fs::PermissionsExt;

    let dir = checkout();
    track(dir.path(), "");
    let files = [("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)];
    for (file, _) in files {
        let permissions = fs::Permissions::from_mode(0o444);
        fs::set_permissions(dir.path().join(file), permissions).expect("read-only");
    }
    let (server, _mocks) = server();
    let args = ["--cargo", "--create-pr", "--dry-run"];
    let output = update_command(dir.path(), &server, None, &args).output().expect("run");
    assert!(output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("across 2 files"), "{}", text(&output));
    for (file, content) in files {
        assert_eq!(read(&dir, file), content);
        let mode = dir.path().join(file).metadata().expect("metadata").permissions().mode();
        assert_eq!(mode & 0o777, 0o444, "{file}");
    }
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
    assert!(printed.contains("::warning::Pull request #7 does not update"), "{printed}");
    assert!(printed.contains("no matching package named `leaf` found"), "{printed}");
    manifest.assert();
    lockfile.assert();
    pull.assert();
    assert_eq!(read(&dir, "app/Cargo.toml"), MANIFEST);
}

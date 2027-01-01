//! Package sources behind a link, which Cargo looks up like the system.

use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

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
    for is_absolute in [true, false] {
        let dir = checkout_with_linked_home();
        let newer = PACKAGED.replace("1.1.0", "1.1.1");
        package(&dir, "cache/vendor/leaf", &newer);
        let checksum = read(&dir, "projects/vendor/leaf/.cargo-checksum.json");
        fs::write(dir.path().join("cache/vendor/leaf/.cargo-checksum.json"), checksum)
            .expect("checksum");
        if is_absolute {
            name_source_absolutely(&dir, "cache/home");
        }
        track(&dir.path().join("projects/app"), "");
        let (succeeded, printed) = update_app(&dir, "cache/home", None);
        assert_eq!(succeeded, is_absolute, "{printed}");
        let lockfile = read(&dir, "projects/app/Cargo.lock");
        assert_eq!(lockfile.contains(NEW_CHECKSUM), is_absolute, "{lockfile}");
    }
}

fn name_source_absolutely(dir: &TempDir, home: &str) {
    let vendor = dir.path().canonicalize().expect("canonical path").join("projects/vendor");
    let settings = SETTINGS.replace("\"vendor\"", &format!("'{}'", vendor.display()));
    fs::write(dir.path().join(home).join("config.toml"), settings).expect("settings");
}

/// Preview a pull request for `projects/app` and then update it. Returns whether that succeeded,
/// and otherwise checks that both say why and that nothing changed.
fn update_app(dir: &TempDir, home: &str, temporary: Option<&str>) -> (bool, String) {
    let app = dir.path().join("projects/app");
    let files = ["projects/app/Cargo.toml", "projects/app/Cargo.lock"];
    let before = files.map(|file| read(dir, file));
    let (server, _mocks) = server();
    let run = |args: &[&str]| {
        assert_eq!(files.map(|file| read(dir, file)), before);
        let mut command = update_command(&app, &server, None, args);
        if let Some(place) = temporary {
            command.envs(["TMPDIR", "TMP", "TEMP"].map(|name| (name, dir.path().join(place))));
        }
        let output = command.env("CARGO_HOME", dir.path().join(home)).output().expect("run");
        (output.status.success(), text(&output))
    };
    let (is_planned, preview) = run(&["--cargo", "--create-pr", "--dry-run"]);
    let (succeeded, printed) = run(&["--cargo"]);
    for printed in [&preview, &printed] {
        let is_refused = [
            "temporary directory would not use",
            "which a copy of the checkout does not have",
            "in only one of the checkout and its copy",
        ];
        let is_refused = is_refused.iter().any(|message| printed.contains(message));
        assert_eq!(is_refused, !succeeded, "{printed}");
    }
    assert!(is_planned, "{preview}");
    assert_eq!(files.map(|file| read(dir, file)) != before, succeeded, "{printed}");
    (succeeded, printed)
}

/// `vendor` leads from `cache/` to the packages in `projects/`. One of these inherits its version
/// from the workspace above the name that Cargo used, which is 1.1.0 in `projects/`.
fn checkout_with_two_workspaces(cache: &Path, [link, vendor]: [&str; 2], version: &str) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let (projects, cache) = (dir.path().join("projects"), dir.path().join(cache));
    for (place, version) in [(&projects, "1.1.0"), (&cache, version)] {
        let members = "members = [\"vendor/leaf\"]\nexclude = [\"app\"]\nresolver = \"3\"";
        let workspace =
            format!("[workspace]\n{members}\n[workspace.package]\nversion = \"{version}\"\n");
        fs::create_dir_all(place).expect("directory");
        fs::write(place.join("Cargo.toml"), workspace).expect("workspace");
    }
    package(&dir, "projects/app", &MANIFEST.replace("\"1.0.0", "\"~1.0.0"));
    for (place, version) in [("old", "version = \"1.0.0\""), ("leaf", "version.workspace = true")] {
        let place = format!("projects/vendor/{place}");
        package(&dir, &place, &format!("[package]\nname = \"leaf\"\n{version}\n"));
        let checksum = dir.path().join(place).join(".cargo-checksum.json");
        fs::write(checksum, r#"{"files":{},"package":null}"#).expect("checksum");
    }
    fs::create_dir(cache.join("home")).expect("directory");
    fs::write(cache.join("home/config.toml"), SETTINGS).expect("settings");
    symlink(link, projects.join(".cargo")).expect("link");
    symlink(vendor, cache.join("vendor")).expect("link");
    dir
}

#[test]
fn the_temporary_directory_does_not_replace_the_workspace_of_a_package() {
    for (cache, links) in [
        ("cache", ["../cache/home", "../projects/vendor"]),
        ("projects/app/cache", ["app/cache/home", "../../vendor"]),
    ] {
        // With the same version, Cargo would still go another way
        for (version, is_absolute) in [("1.1.1", false), ("1.1.0", false), ("1.1.1", true)] {
            let case = format!("{cache}, {version}, absolute: {is_absolute}");
            let dir = checkout_with_two_workspaces(Path::new(cache), links, version);
            let home = format!("{cache}/home");
            if is_absolute {
                name_source_absolutely(&dir, &home);
            }
            let manifest = format!("{}/projects/app/Cargo.toml", dir.path().display());
            let cargo = |args: &[&str]| {
                let args = [args, &["--manifest-path", &manifest]].concat();
                let output = offline_cargo(&dir, &home, &args);
                assert!(output.status.success(), "{case}: {}", text(&output));
            };
            cargo(&["generate-lockfile"]);
            track(&dir.path().join("projects/app"), "");
            let (succeeded, printed) = update_app(&dir, &home, None);
            assert_eq!(succeeded, is_absolute, "{case}: {printed}");
            cargo(&["metadata", "--locked", "--format-version=1"]);
        }
    }
}

/// Where a packaged `leaf` is, how it inherits its version, and the places of its workspace from
/// the checkout in `projects/app` and from a temporary directory in `cache/`.
struct Inherited {
    source: &'static str,
    leaf: &'static str,
    workspaces: [&'static str; 2],
}

const INHERITED: [Inherited; 2] = [
    Inherited {
        source: "sources/vendor",
        leaf: "version.workspace = true",
        workspaces: ["projects/sources", "cache/sources"],
    },
    Inherited {
        source: "app/vendor",
        leaf: "version.workspace = true\nworkspace = \"../../../policy\"",
        workspaces: ["projects/policy", "cache/policy"],
    },
];

fn checkout_with(Inherited { source, leaf, workspaces }: &Inherited) -> TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    package(&dir, "projects/app", &MANIFEST.replace("\"1.0.0", "\"~1.0.0"));
    for (place, details) in [("old", "version = \"1.0.0\""), ("leaf", leaf)] {
        let place = format!("projects/{source}/{place}");
        package(&dir, &place, &format!("[package]\nname = \"leaf\"\n{details}\n"));
        let checksum = dir.path().join(place).join(".cargo-checksum.json");
        fs::write(checksum, r#"{"files":{},"package":null}"#).expect("checksum");
    }
    for (place, version) in workspaces.iter().zip(["1.1.0", "1.1.1"]) {
        let members = "members = [\"vendor/leaf\"]\nresolver = \"3\"";
        let workspace =
            format!("[workspace]\n{members}\n[workspace.package]\nversion = \"{version}\"\n");
        fs::create_dir_all(dir.path().join(place)).expect("directory");
        fs::write(dir.path().join(place).join("Cargo.toml"), workspace).expect("workspace");
    }
    if source.starts_with("sources") {
        let link = dir.path().join("cache").join(source);
        symlink(format!("../../projects/{source}"), link).expect("link");
    }
    let path = source.strip_prefix("app/").map_or_else(|| format!("../{source}"), str::to_owned);
    let settings = dir.path().join("projects/app/.cargo");
    fs::create_dir(&settings).expect("directory");
    fs::write(settings.join("config.toml"), SETTINGS.replace("vendor", &path)).expect("settings");
    fs::create_dir(dir.path().join("home")).expect("directory");
    dir
}

/// A relative path out of the checkout starts from another place in the temporary directory.
#[test]
fn the_temporary_directory_does_not_replace_a_workspace_out_of_the_checkout() {
    for inherited in &INHERITED {
        for needs_temporary in [false, true] {
            let case = format!("{}, {needs_temporary}", inherited.source);
            let dir = checkout_with(inherited);
            if needs_temporary {
                // This workspace claims a copy next to the checkout
                let workspace = "[workspace]\nmembers = []\nexclude = [\"app\", \"sources\"]\n";
                fs::write(dir.path().join("projects/Cargo.toml"), workspace).expect("workspace");
            }
            let manifest = format!("{}/projects/app/Cargo.toml", dir.path().display());
            let cargo = |args: &[&str]| {
                let mut cargo = Command::new("cargo");
                cargo.args(args).args(["--offline", "--manifest-path", &manifest]);
                cargo.current_dir(dir.path().join("projects/app"));
                let output = cargo.env("CARGO_HOME", dir.path().join("home")).output();
                let output = output.expect("cargo");
                assert!(output.status.success(), "{case}: {}", text(&output));
            };
            cargo(&["generate-lockfile"]);
            track(&dir.path().join("projects/app"), "");
            let (succeeded, printed) = update_app(&dir, "home", Some("cache"));
            assert_eq!(succeeded, !needs_temporary, "{case}: {printed}");
            cargo(&["metadata", "--locked", "--format-version=1"]);
        }
    }
}

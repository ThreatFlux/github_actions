//! A package source in the checkout can have manifests that change with the others, and it has
//! to be the same on the base branch.

use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

use tempfile::TempDir;

use super::{
    ABSENT, LOCKFILE, MANIFEST, NEW_CHECKSUM, SETTINGS, checkout,
    packages::{Proposal, package, propose, propose_with_home},
    read, server, text, track, update_command,
};

/// The package in the source of [`checkout`].
pub const PACKAGED: &str = "[package]\nname = \"leaf\"\nversion = \"1.1.0\"\nedition = \"2024\"\n";

pub fn packaged_checksum(package: &str) -> String {
    format!(r#"{{"files":{{}},"package":"{package}"}}"#)
}

/// The hash that Git gives to a file with this content.
pub fn hash_of(content: &str) -> String {
    let mut git = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("git");
    git.stdin.take().expect("input").write_all(content.as_bytes()).expect("input");
    let output = git.wait_with_output().expect("git");
    String::from_utf8(output.stdout).expect("hash").trim().to_owned()
}

/// A checkout whose package source has a package `mid` that needs exactly `leaf` 1.0.0, in its
/// own manifest or as the workspace says.
pub fn checkout_with_packaged_dependency(is_inherited: bool) -> TempDir {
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

pub fn offline_cargo(dir: &TempDir, home: &str, args: &[&str]) -> Output {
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

        let (server, _mocks) = server();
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

/// The files that decide on a lockfile in `vendor/`, with their contents.
pub fn packaged_files(dir: &TempDir) -> Vec<(String, String)> {
    let packages = fs::read_dir(dir.path().join("vendor")).expect("source");
    let packages = packages.map(|package| package.expect("package"));
    let names = packages.filter(|package| package.path().is_dir()).map(|dir| dir.file_name());
    let names = names.map(|name| name.into_string().expect("name")).collect::<Vec<_>>();
    let files = names.iter().flat_map(|name| {
        ["Cargo.toml", ".cargo-checksum.json"].map(|file| format!("vendor/{name}/{file}"))
    });
    files.map(|file| (file.clone(), read(dir, &file))).collect()
}

/// The package source has a version of `leaf` that needs `mid`, which the lockfile then has.
fn checkout_with_new_dependency(dependency: &str) -> TempDir {
    let dir = checkout();
    package(&dir, "vendor/leaf", &format!("{PACKAGED}[dependencies]\nmid{dependency}\n"));
    package(&dir, "vendor/mid", "[package]\nname = \"mid\"\nversion = \"1.0.0\"\n");
    let checksum = packaged_checksum(&"2".repeat(64));
    fs::write(dir.path().join("vendor/mid/.cargo-checksum.json"), checksum).expect("checksum");
    let workspace = "[workspace.dependencies]\nmid = \"1.0.0\"\n";
    fs::write(dir.path().join("Cargo.toml"), format!("{MANIFEST}{workspace}")).expect("manifest");
    dir
}

/// Open a pull request from a checkout with another home directory of Cargo, where the base
/// branch is the same except for one file, and Git ignores some.
fn propose_with_change(dir: &TempDir, home: &str, change: (&str, &str), ignored: &str) -> Proposal {
    if !dir.path().join(home).exists() {
        fs::rename(dir.path().join(".cargo"), dir.path().join(home)).expect("settings");
    }
    track(dir.path(), ignored);
    let settings = format!("{home}/config.toml");
    let mut files = packaged_files(dir);
    files.push((String::from(".cargo/config.toml"), ABSENT.to_owned()));
    for (path, content) in [
        ("Cargo.toml", read(dir, "Cargo.toml")),
        ("Cargo.lock", LOCKFILE.to_owned()),
        (&settings, read(dir, &settings)),
        (change.0, change.1.to_owned()),
    ] {
        files.retain(|(known, _)| known != path);
        files.push((path.to_owned(), content));
    }
    let files = files.iter().map(|(path, content)| (path.as_str(), content.as_str()));
    let files = files.collect::<Vec<_>>();
    propose_with_home(dir, &files, Some(&dir.path().join(home)))
}

#[test]
fn a_pull_request_needs_the_same_package_source() {
    let (other, missing) = ("is not the same on the base branch", "and not in the checkout");
    let inherited = ".workspace = true";
    let other_checksum = packaged_checksum(&"3".repeat(64));
    let other_version = PACKAGED.replace("1.1.0", "1.1.1");
    for (dependency, home, file, on_base, message) in [
        (" = \"1.0.0\"", ".cargo", "vendor/leaf/src/lib.rs", "// other", None),
        (" = \"1.0.0\"", "home", "vendor/.hidden/Cargo.toml", "", None),
        (" = \"1.0.0\"", ".cargo", "vendor/index/src/lib.rs", "// other", None),
        (" = \"1.0.0\"", ".cargo", "vendor/Cargo.toml", "[workspace]\n", None),
        (" = \"1.0.0\"", ".cargo", "vendor/leaf/Cargo.toml", PACKAGED, Some(other)),
        (" = \"1.0.0\"", "home", "vendor/leaf/Cargo.toml", PACKAGED, Some(other)),
        (" = \"1.0.0\"", ".cargo", "vendor/mid/Cargo.toml", ABSENT, Some(other)),
        (
            " = \"1.0.0\"",
            ".cargo",
            "vendor/leaf/.cargo-checksum.json",
            &other_checksum,
            Some(other),
        ),
        (" = \"1.0.0\"", ".cargo", "vendor/new/Cargo.toml", &other_version, Some(missing)),
        (" = \"1.0.0\"", ".cargo", "vendor/new", "-> ../new", Some(missing)),
        (inherited, ".cargo", "vendor/leaf/src/lib.rs", "// other", None),
        (inherited, ".cargo", "vendor/Cargo.toml", "[workspace]\n", Some("is on the base branch")),
    ] {
        let case = format!("{home}, {file}, {dependency}");
        let dir = checkout_with_new_dependency(dependency);
        let Proposal { printed, succeeded, has_branch, has_lockfile } =
            propose_with_change(&dir, home, (file, on_base), "");
        assert_eq!(
            [succeeded, has_branch, has_lockfile],
            [message.is_none(); 3],
            "{case}: {printed}"
        );
        assert!(message.is_none_or(|message| printed.contains(message)), "{case}: {printed}");
    }
}

/// Each case has another reason why the base branch has another workspace for a package.
#[test]
fn a_pull_request_needs_the_inherited_workspace() {
    let dependency = "[dependencies]\nlints.workspace = true\n";
    let version = PACKAGED.replace("version = \"1.1.0\"", "version.workspace = true");
    let pinned = |version: &str| {
        format!(
            "[workspace]\nmembers = [\"leaf\"]\n[workspace.dependencies]\nlints = \"={version}\"\n[workspace.lints.rust]\nunused = \"allow\"\n"
        )
    };
    let versioned = "[workspace]\nmembers = [\"leaf\"]\n[workspace.package]\nversion = \"1.1.0\"\n";
    for (leaf, workspace, ignored, on_base, message) in [
        (&format!("{PACKAGED}{dependency}"), &*pinned("1.0.0"), "", &*pinned("1.0.0"), ""),
        (
            &format!("{PACKAGED}{dependency}"),
            &pinned("1.0.0"),
            "",
            &pinned("1.0.1"),
            "on the base branch differs",
        ),
        (
            &format!("{PACKAGED}[lints]\nworkspace = true\n"),
            &pinned("1.0.0"),
            "",
            &pinned("1.0.1"),
            "",
        ),
        (
            &version,
            versioned,
            "vendor/Cargo.toml",
            ABSENT,
            "'vendor/Cargo.toml', which Git does not track",
        ),
    ] {
        let dir = checkout();
        package(&dir, "vendor/leaf", leaf);
        package(&dir, "vendor/lints", "[package]\nname = \"lints\"\nversion = \"1.0.0\"\n");
        let checksum = packaged_checksum(&"2".repeat(64));
        fs::write(dir.path().join("vendor/lints/.cargo-checksum.json"), checksum)
            .expect("checksum");
        fs::write(dir.path().join("vendor/Cargo.toml"), workspace).expect("workspace");
        let Proposal { printed, has_branch, has_lockfile, .. } =
            propose_with_change(&dir, "cargo-home", ("vendor/Cargo.toml", on_base), ignored);
        assert!(printed.contains(message), "{leaf}: {printed}");
        assert_eq!(has_lockfile, message.is_empty(), "{leaf}: {printed}");
        assert_eq!(has_branch, !message.contains("differs"), "{leaf}: {printed}");
    }
}

/// A package can take only its version from a workspace, here the one in the package source.
#[test]
fn a_pull_request_needs_the_same_inherited_version() {
    let workspace = |version: &str| {
        format!("[workspace]\nmembers = [\"leaf\"]\n[workspace.package]\nversion = \"{version}\"\n")
    };
    for (home, version, is_same) in [
        (".cargo", "1.1.0", true),
        (".cargo", "1.1.1", false),
        ("cargo-home", "1.1.0", true),
        ("cargo-home", "1.1.1", false),
    ] {
        let dir = checkout();
        let inheriting = PACKAGED.replace("version = \"1.1.0\"", "version.workspace = true");
        package(&dir, "vendor/leaf", &inheriting);
        fs::write(dir.path().join("vendor/Cargo.toml"), workspace("1.1.0")).expect("workspace");
        let on_base = workspace(version);
        let Proposal { printed, has_branch, has_lockfile, .. } =
            propose_with_change(&dir, home, ("vendor/Cargo.toml", &on_base), "");
        assert_eq!([has_branch, has_lockfile], [is_same; 2], "{home}, {version}: {printed}");
        assert_eq!(printed.contains("'vendor/Cargo.toml' on the base"), !is_same, "{printed}");
    }
}

/// Settings that select a package source decide on the lockfile. Others can be private.
#[test]
fn a_pull_request_needs_the_settings_that_select_a_source() {
    let select = "[source.crates-io]\nreplace-with = \"other\"\n";
    for (settings, included, message) in [
        ("[build]\njobs = 2\n[registries.company]\ntoken = \"secret\"\n", "", ""),
        (
            "[registries.company]\nindex = \"sparse+https://example.test/\"\n",
            "",
            "'.cargo/config.toml', which Git does not track",
        ),
        (select, "", "'.cargo/config.toml', which Git does not track"),
        ("include = [\"more.toml\"]\n", "[build]\njobs = 2\n", ""),
        ("include = [\"more.toml\"]\n", select, "'.cargo/config.toml', which Git does not track"),
    ] {
        let dir = checkout();
        // Both sources have the version
        let other = tempfile::tempdir().expect("tempdir");
        fs::rename(checkout().path().join("vendor"), other.path().join("vendor")).expect("source");
        let other_settings =
            format!("[source.other]\ndirectory = '{}/vendor'\n", other.path().display());
        let sources = read(&dir, ".cargo/config.toml") + &other_settings;
        fs::create_dir(dir.path().join("cargo-home")).expect("directory");
        fs::write(dir.path().join("cargo-home/config.toml"), sources).expect("sources");
        fs::write(dir.path().join(".cargo/config.toml"), settings).expect("settings");
        fs::write(dir.path().join(".cargo/more.toml"), included).expect("settings");
        let more = (".cargo/more.toml", included);
        let Proposal { printed, succeeded, has_lockfile, .. } =
            propose_with_change(&dir, "cargo-home", more, ".cargo/config.toml");
        assert!(succeeded && printed.contains(message), "{settings}{included}: {printed}");
        assert_eq!(has_lockfile, message.is_empty(), "{settings}{included}: {printed}");
    }
}

/// An older manifest can have `project` in place of `package`, also where it names a workspace.
#[test]
fn a_pull_request_needs_the_workspace_of_an_older_package() {
    let workspace = |version: &str| {
        format!(
            "[workspace]\nmembers = [\"../vendor/leaf\"]\n[workspace.package]\nversion = \"{version}\"\n"
        )
    };
    for (version, is_same) in [("1.1.0", true), ("1.1.1", false)] {
        let dir = checkout();
        let older =
            "[project]\nname = \"leaf\"\nworkspace = \"../../policy\"\nversion.workspace = true\n";
        package(&dir, "vendor/leaf", older);
        fs::create_dir(dir.path().join("policy")).expect("directory");
        fs::write(dir.path().join("policy/Cargo.toml"), workspace("1.1.0")).expect("workspace");
        let on_base = workspace(version);
        let Proposal { printed, has_branch, has_lockfile, .. } =
            propose_with_change(&dir, "cargo-home", ("policy/Cargo.toml", &on_base), "");
        assert_eq!([has_branch, has_lockfile], [is_same; 2], "{version}: {printed}");
        assert_eq!(printed.contains("'policy/Cargo.toml' on the base"), !is_same, "{printed}");
    }
}

/// The base branch cannot have a source that Git ignores.
#[test]
fn a_pull_request_leaves_the_lockfile_for_an_ignored_package_source() {
    let dir = checkout();
    track(dir.path(), "vendor\n");
    let files = [("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)];
    let Proposal { printed, succeeded, has_lockfile, .. } = propose_with_home(&dir, &files, None);
    assert!(succeeded && !has_lockfile, "{printed}");
    assert!(printed.contains("', which Git does not track"), "{printed}");
}

#[test]
fn a_pull_request_needs_the_same_local_registry() {
    for (version, is_same) in [("1.1.0", true), ("1.1.1", false)] {
        let dir = checkout();
        let entry = |version: &str| {
            format!(
                "{{\"name\":\"leaf\",\"vers\":\"{version}\",\"deps\":[],\"cksum\":\"{NEW_CHECKSUM}\",\"features\":{{}},\"yanked\":false}}\n"
            )
        };
        let index = dir.path().join("registry/index/le/af");
        fs::create_dir_all(&index).expect("directory");
        fs::write(index.join("leaf"), entry("1.1.0")).expect("index");
        fs::write(dir.path().join("registry/leaf-1.1.0.crate"), "").expect("package");
        let settings = read(&dir, ".cargo/config.toml")
            .replace("directory = \"vendor\"", "local-registry = \"registry\"");
        fs::write(dir.path().join(".cargo/config.toml"), &settings).expect("configuration");
        track(dir.path(), "");
        let on_base = entry(version);
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            (".cargo/config.toml", &*settings),
            ("registry/index/le/af/leaf", &*on_base),
            ("registry/leaf-1.1.0.crate", ""),
        ];
        let Proposal { printed, succeeded, has_lockfile, .. } =
            propose_with_home(&dir, &files, None);
        assert_eq!([succeeded, has_lockfile], [is_same; 2], "{printed}");
        assert_eq!(printed.contains("'registry/index/le/af/leaf' in a package"), !is_same);
    }
}

/// A name can be a directory source and a registry, and then the files of both count.
#[test]
fn a_directory_can_be_two_kinds_of_package_source() {
    let other = packaged_checksum(&"2".repeat(64));
    for (more, on_base, is_same) in [
        ("", None, true),
        ("[source.unused]\nlocal-registry = \"vendor\"\n", None, true),
        ("[source.unused]\nlocal-registry = \"vendor\"\n", Some(&other), false),
    ] {
        let dir = checkout();
        let settings = format!("{SETTINGS}{more}");
        fs::write(dir.path().join(".cargo/config.toml"), &settings).expect("settings");
        track(dir.path(), "");
        let checksum = packaged_checksum(NEW_CHECKSUM);
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            (".cargo/config.toml", &settings),
            ("vendor/leaf/.cargo-checksum.json", on_base.unwrap_or(&checksum)),
        ];
        let Proposal { printed, succeeded, has_branch, has_lockfile } = propose(&dir, &files);
        assert_eq!([succeeded, has_branch, has_lockfile], [is_same; 3], "{printed}");
    }
}

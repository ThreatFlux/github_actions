//! The path that Cargo reads can be a link, and one name of its configuration hides the other.

use std::{fs, os::unix::fs::symlink};

use tempfile::TempDir;

use super::{
    ABSENT, LOCKFILE, MANIFEST, NEW_CHECKSUM, SETTINGS, checkout,
    packages::{MEMBER, Proposal, package, patch_to, propose, propose_with_home, toml_path},
    read, server,
    sources::{PACKAGED, packaged_files},
    text, track, update,
};

/// Link to settings, where the target is in the checkout and on the base branch.
#[test]
fn a_pull_request_needs_the_links_to_settings() {
    let content = SETTINGS.to_owned() + &patch_to("'member'");
    let (config, member) = (".cargo/config.toml", ".cargo/member.toml");
    for (link, target, on_base, settings, is_same) in [
        (config, "member.toml", "-> member.toml", member, true),
        (config, "member.toml", "-> other.toml", member, false),
        (config, "member.toml", SETTINGS, member, false),
        (".cargo", "settings", "-> settings", "settings/config.toml", true),
        (".cargo", "settings", "-> other", "settings/config.toml", false),
    ] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::remove_dir_all(dir.path().join(".cargo")).expect("remove settings");
        let file = dir.path().join(settings);
        fs::create_dir_all(file.parent().expect("parent")).expect("directory");
        fs::write(file, &content).expect("settings");
        symlink(target, dir.path().join(link)).expect("link");
        track(dir.path(), "");
        let mut files = vec![
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            ("member/Cargo.toml", MEMBER),
            (settings, &*content),
            (link, on_base),
        ];
        if link != config {
            files.push((config, ABSENT));
        }
        let Proposal { printed, succeeded, has_branch, has_lockfile } = propose(&dir, &files);
        let message = format!("'{link}' is not the same link on the base branch");
        assert_eq!([succeeded, has_branch, has_lockfile], [is_same; 3], "{on_base}: {printed}");
        assert_eq!(printed.contains(&message), !is_same, "{on_base}: {printed}");
    }
}

/// `..` goes up from where `jump` leads, and not from where it is.
#[test]
fn a_pull_request_needs_the_settings_behind_several_links() {
    let content = SETTINGS.to_owned() + &patch_to("'member'");
    for (on_base, is_same) in [(&*content, true), (SETTINGS, false)] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::create_dir_all(dir.path().join("settings/deep")).expect("directory");
        fs::write(dir.path().join("settings/deep/file"), "").expect("file");
        fs::write(dir.path().join("settings/real.toml"), &content).expect("settings");
        fs::remove_file(dir.path().join(".cargo/config.toml")).expect("remove settings");
        symlink("settings/deep", dir.path().join("jump")).expect("link");
        symlink("../jump/../real.toml", dir.path().join(".cargo/config.toml")).expect("link");
        track(dir.path(), "");
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            ("member/Cargo.toml", MEMBER),
            (".cargo/config.toml", "-> ../jump/../real.toml"),
            ("jump", "-> settings/deep"),
            ("settings/real.toml", on_base),
        ];
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&dir, &files);
        assert_eq!([succeeded, has_lockfile], [is_same; 2], "{printed}");
        assert_eq!(printed.contains("'settings/real.toml' on the base"), !is_same, "{printed}");
    }
}

#[test]
fn a_pull_request_needs_the_link_to_a_package() {
    for (on_base, is_same) in [("-> real", true), ("-> other", false)] {
        let dir = checkout();
        package(&dir, "real", MEMBER);
        package(&dir, "other", MEMBER);
        symlink("real", dir.path().join("member")).expect("link");
        let manifest = format!("{MANIFEST}member = {{ path = \"member\" }}\n[workspace]\n");
        fs::write(dir.path().join("Cargo.toml"), &manifest).expect("manifest");
        track(dir.path(), "");
        let files = [
            ("Cargo.toml", &*manifest),
            ("Cargo.lock", LOCKFILE),
            ("real/Cargo.toml", MEMBER),
            ("other/Cargo.toml", MEMBER),
            ("member", on_base),
        ];
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&dir, &files);
        assert_eq!([succeeded, has_lockfile], [is_same; 2], "{on_base}: {printed}");
        assert_eq!(printed.contains("'member' is not the same link"), !is_same, "{printed}");
    }
}

fn add_settings(dir: &TempDir, name: &str) {
    fs::write(dir.path().join(".cargo").join(name), SETTINGS).expect("settings");
}

/// Git does not track the settings that Cargo reads here, and the base branch has patches.
#[test]
fn private_settings_do_not_hide_those_of_the_base_branch() {
    let patches = SETTINGS.to_owned() + &patch_to("'member'");
    for (private, tracked, message) in [
        (
            "config",
            "config.toml",
            "the lockfile depends on '.cargo/config', which Git does not track",
        ),
        (
            "config.toml",
            "config.toml",
            "the lockfile depends on '.cargo/config.toml', which Git does not track",
        ),
    ] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::write(dir.path().join(".cargo/config.toml"), &patches).expect("settings");
        track(dir.path(), if private == tracked { ".cargo" } else { "" });
        add_settings(&dir, private);
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            ("member/Cargo.toml", MEMBER),
            (".cargo/config.toml", &*patches),
        ];
        let Proposal { printed, has_lockfile, .. } = propose(&dir, &files);
        assert!(printed.contains(message), "{private}: {printed}");
        assert!(!has_lockfile, "{private}: {printed}");
    }
}

/// A package in the source can be a link, which has to be on the base branch as well.
#[test]
fn a_pull_request_needs_the_link_to_a_packaged_version() {
    let version = PACKAGED.replace("1.1.0", "1.1.1");
    for (ignored, on_base, message) in [
        ("", "-> ../packages/new", ""),
        ("", "-> ../packages/other", "'vendor/new' is not the same link"),
        ("/vendor/new", ABSENT, "the lockfile depends on 'vendor/new', which Git does not track"),
    ] {
        let dir = checkout();
        package(&dir, "packages/new", &version);
        let checksum = read(&dir, "vendor/leaf/.cargo-checksum.json");
        fs::write(dir.path().join("packages/new/.cargo-checksum.json"), &checksum)
            .expect("checksum");
        symlink("../packages/new", dir.path().join("vendor/new")).expect("link");
        track(dir.path(), ignored);
        let files = [
            ("Cargo.toml", MANIFEST),
            ("Cargo.lock", LOCKFILE),
            ("packages/new/Cargo.toml", &version),
            ("packages/new/.cargo-checksum.json", &checksum),
            ("vendor/new", on_base),
        ];
        let Proposal { printed, has_branch, has_lockfile, .. } = propose(&dir, &files);
        assert!(printed.contains(message), "{on_base}: {printed}");
        assert_eq!(has_branch, !message.contains("same link"), "{on_base}: {printed}");
        assert_eq!(has_lockfile, message.is_empty(), "{on_base}: {printed}");
    }
}

/// The link leads to the checkout itself, which has the settings at its top.
#[test]
fn a_pull_request_needs_a_link_back_to_the_checkout() {
    let patches = SETTINGS.to_owned() + &patch_to("'member'");
    for link in ["cargo-home", ".cargo"] {
        for (on_base, is_same) in [("-> .", true), ("-> policy", false)] {
            let dir = checkout();
            package(&dir, "member", MEMBER);
            fs::remove_dir_all(dir.path().join(".cargo")).expect("remove settings");
            fs::create_dir(dir.path().join("policy")).expect("directory");
            fs::write(dir.path().join("config.toml"), SETTINGS).expect("settings");
            fs::write(dir.path().join("policy/config.toml"), &patches).expect("settings");
            symlink(".", dir.path().join(link)).expect("link");
            track(dir.path(), "");
            let files = [
                ("Cargo.toml", MANIFEST),
                ("Cargo.lock", LOCKFILE),
                ("member/Cargo.toml", MEMBER),
                ("config.toml", SETTINGS),
                ("policy/config.toml", &patches),
                (".cargo/config.toml", ABSENT),
                (link, on_base),
            ];
            let empty = tempfile::tempdir().expect("tempdir");
            let home = dir.path().join(link);
            let home = if link == ".cargo" { empty.path() } else { &*home };
            let proposal = propose_with_home(&dir, &files, Some(home));
            let Proposal { printed, succeeded, has_branch, has_lockfile } = proposal;
            assert_eq!([succeeded, has_branch, has_lockfile], [is_same; 3], "{link}: {printed}");
            let message = format!("'{link}' is not the same link on the base branch");
            assert_eq!(printed.contains(&message), !is_same, "{link}: {printed}");
        }
    }
}

/// Nothing in the checkout shows that `.cargo` is a link to the settings on the base branch.
#[test]
fn a_pull_request_needs_a_link_that_only_the_base_branch_has() {
    let patches = SETTINGS.to_owned() + &patch_to("'member'");
    let dir = checkout();
    package(&dir, "member", MEMBER);
    fs::rename(dir.path().join(".cargo"), dir.path().join("settings")).expect("move settings");
    track(dir.path(), "");
    let home = tempfile::tempdir().expect("tempdir");
    let vendor = toml_path(&dir.path().join("vendor"));
    fs::write(home.path().join("config.toml"), SETTINGS.replace("\"vendor\"", &vendor))
        .expect("settings");
    let others = [("settings/config.toml", &*patches), (".cargo/config.toml", ABSENT)];
    for (link, is_same) in [(ABSENT, true), ("-> settings", false)] {
        let files = [("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE), (".cargo", link)];
        let files = [&files[..], &others].concat();
        let proposal = propose_with_home(&dir, &files, Some(home.path()));
        let Proposal { printed, succeeded, has_branch, has_lockfile } = proposal;
        assert_eq!([succeeded, has_branch, has_lockfile], [is_same; 3], "{link}: {printed}");
        assert_eq!(
            printed.contains("'.cargo' is a link on the base branch"),
            !is_same,
            "{printed}"
        );
    }
}

/// A package in `alias/`, whose manifest is a link to the one in `actual/` that needs `leaf`
/// 1.0.0. The source has both versions, so Cargo finds the old one as well.
fn checkout_with_linked_manifest() -> TempDir {
    let dir = checkout();
    package(
        &dir,
        "vendor/leaf-1.0.0",
        "[package]\nname = \"leaf\"\nversion = \"1.0.0\"\nedition = \"2024\"\n",
    );
    let checksum = read(&dir, "vendor/leaf/.cargo-checksum.json").replace('1', "0");
    fs::write(dir.path().join("vendor/leaf-1.0.0/.cargo-checksum.json"), checksum)
        .expect("checksum");
    for place in ["actual", "alias"] {
        package(&dir, place, LINKED);
    }
    fs::remove_file(dir.path().join("alias/Cargo.toml")).expect("remove manifest");
    symlink("../actual/Cargo.toml", dir.path().join("alias/Cargo.toml")).expect("link");
    dir
}

const LINKED: &str = "[package]\nname = \"member\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nleaf = \"=1.0.0\"\n";

/// The lockfile of a project that uses only the package in `alias/`.
fn linked_lockfile() -> String {
    let member =
        "[[package]]\nname = \"member\"\nversion = \"0.1.0\"\ndependencies = [\n \"leaf\",\n]\n";
    format!("{}\n{member}", LOCKFILE.replace(" \"leaf\",", " \"member\","))
}

#[test]
fn a_linked_manifest_changes_with_the_one_that_it_leads_to() {
    let manifest = MANIFEST.replace("leaf = \"1.0.0\"", "member = { path = \"alias\" }");
    let lockfile = linked_lockfile();
    let prepare = || {
        let dir = checkout_with_linked_manifest();
        fs::write(dir.path().join("Cargo.toml"), &manifest).expect("manifest");
        fs::write(dir.path().join("Cargo.lock"), &lockfile).expect("lockfile");
        track(dir.path(), "");
        dir
    };
    let packaged = packaged_files(&prepare());
    for (on_base, is_same) in [("-> ../actual/Cargo.toml", true), (LINKED, false)] {
        let mut files = vec![
            ("Cargo.toml", &*manifest),
            ("Cargo.lock", &lockfile),
            ("actual/Cargo.toml", LINKED),
            ("alias/Cargo.toml", on_base),
        ];
        files.extend(packaged.iter().map(|(path, content)| (path.as_str(), content.as_str())));
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&prepare(), &files);
        assert_eq!([succeeded, has_lockfile], [is_same; 2], "{on_base}: {printed}");
    }

    let dir = prepare();
    let (server, _mocks) = server();
    let output = update(dir.path(), &server, None, &["--cargo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(read(&dir, "alias/Cargo.toml").contains("=1.1.0"));
    assert!(dir.path().join("alias/Cargo.toml").is_symlink());
    assert!(read(&dir, "Cargo.lock").contains(NEW_CHECKSUM), "{}", read(&dir, "Cargo.lock"));
}

/// The directory of a linked manifest can have a lockfile of its own.
#[test]
fn a_lockfile_next_to_a_linked_manifest_is_refreshed() {
    let own = LOCKFILE.replace("demo", "member");
    let dir = checkout_with_linked_manifest();
    for file in ["Cargo.toml", "Cargo.lock"] {
        fs::remove_file(dir.path().join(file)).expect("remove file");
    }
    track(dir.path(), "");
    let packaged = packaged_files(&dir);
    let mut files = vec![
        ("actual/Cargo.toml", LINKED),
        ("alias/Cargo.toml", "-> ../actual/Cargo.toml"),
        ("alias/Cargo.lock", &*own),
    ];
    files.extend(packaged.iter().map(|(path, content)| (path.as_str(), content.as_str())));
    let proposal = propose(&dir, &files);
    assert!(!proposal.has_branch, "{}", proposal.printed);
    assert!(
        proposal.printed.contains("'alias/Cargo.lock' is on the base branch"),
        "{}",
        proposal.printed
    );

    fs::write(dir.path().join("alias/Cargo.lock"), &own).expect("lockfile");
    track(dir.path(), "");
    let proposal = propose(&dir, &files);
    assert!(proposal.has_lockfile, "{}", proposal.printed);
    let (server, _mocks) = server();
    let output = update(dir.path(), &server, None, &["--cargo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(read(&dir, "alias/Cargo.lock").contains(NEW_CHECKSUM));
}

/// An update would replace the link with a file, or change a file that it does not name.
#[test]
fn a_linked_lockfile_is_left_to_the_user() {
    for (content, ignored) in [(Some(LOCKFILE), ""), (Some(LOCKFILE), "Cargo.lock"), (None, "")] {
        let dir = checkout();
        fs::remove_file(dir.path().join("Cargo.lock")).expect("remove lockfile");
        if let Some(content) = content {
            fs::write(dir.path().join("real.lock"), content).expect("lockfile");
        }
        symlink("real.lock", dir.path().join("Cargo.lock")).expect("link");
        track(dir.path(), ignored);
        let mut files = vec![("Cargo.toml", MANIFEST)];
        if ignored.is_empty() {
            files.push(("Cargo.lock", "-> real.lock"));
        }
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&dir, &files);
        assert!(succeeded && !has_lockfile, "{printed}");
        let reason = "'Cargo.lock' is a symbolic link";
        assert_eq!(printed.contains(reason), ignored.is_empty(), "{printed}");
        assert!(printed.contains("`Cargo.lock`"), "{printed}");

        let (server, _mocks) = server();
        let output = update(dir.path(), &server, None, &["--cargo"]);
        assert!(!output.status.success(), "{}", text(&output));
        assert!(text(&output).contains(reason), "{}", text(&output));
        assert_eq!(read(&dir, "Cargo.toml"), MANIFEST);
        assert_eq!(dir.path().join("real.lock").exists(), content.is_some());
    }
}

/// Cargo does not read it, and it leads to the one that it reads.
#[test]
fn a_member_can_link_to_the_lockfile_of_its_workspace() {
    let dir = checkout();
    package(&dir, "member", MEMBER);
    let workspace = format!("{MANIFEST}[workspace]\nmembers = [\"member\"]\n");
    fs::write(dir.path().join("Cargo.toml"), workspace).expect("workspace");
    symlink("../Cargo.lock", dir.path().join("member/Cargo.lock")).expect("link");
    let (server, _mocks) = server();
    let output = update(dir.path(), &server, None, &["--cargo"]);
    assert!(output.status.success(), "{}", text(&output));
    assert!(read(&dir, "member/Cargo.lock").contains(NEW_CHECKSUM));
}

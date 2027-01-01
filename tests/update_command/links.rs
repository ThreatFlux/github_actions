//! The path that Cargo reads can be a link, and one name of its configuration hides the other.

use std::{fs, os::unix::fs::symlink};

use tempfile::TempDir;

use super::{
    ABSENT, LOCKFILE, MANIFEST, SETTINGS, checkout,
    packages::{MEMBER, Proposal, package, patch_to, propose},
    track,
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
            "'.cargo/config.toml' is on the base branch, and Git does not",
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

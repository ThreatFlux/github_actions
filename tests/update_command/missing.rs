//! Files that Git tracks or the base branch has, and the checkout does not.

use std::{fs, process::Command};

use tempfile::TempDir;

use super::{
    ABSENT, LOCKFILE, MANIFEST, SETTINGS, checkout,
    packages::{MEMBER, Proposal, package, patch_to, propose, propose_with_home},
    track,
};

/// How the checkout lost a file that the base branch has.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Lost {
    /// Git still tracks it.
    Deleted,
    /// The same in a sparse checkout, where Git does not call it deleted.
    Sparse,
    Untracked,
}

fn lose(dir: &TempDir, file: &str, lost: Lost) {
    fs::remove_file(dir.path().join(file)).expect("remove file");
    let args = match lost {
        Lost::Deleted => return,
        Lost::Sparse => vec!["update-index", "--skip-worktree", file],
        Lost::Untracked => vec!["add", "."],
    };
    let git = Command::new("git").args(args).current_dir(dir.path()).status();
    assert!(git.expect("git").success());
}

/// With a deleted file, the lockfile is named as stale. One that only the base branch has is
/// not known before the comparison, which stops the run.
fn assert_lost(file: &str, lost: Lost, proposal: &Proposal) {
    let Proposal { printed, .. } = proposal;
    let is_deleted = lost == Lost::Deleted;
    assert_eq!(proposal.succeeded, is_deleted, "{file}: {printed}");
    assert_eq!(proposal.has_branch, is_deleted, "{file}: {printed}");
    assert!(!proposal.has_lockfile, "{file}: {printed}");
    let on_base = format!("'{file}' is on the base branch, and Git does not track it");
    assert_eq!(printed.contains(&on_base), !is_deleted, "{file}: {printed}");
    assert_eq!(printed.contains("does not update `Cargo.lock`"), is_deleted, "{file}: {printed}");
    assert!(printed.contains(&format!("'{file}'")), "{file}: {printed}");
}

#[test]
fn a_pull_request_names_a_lockfile_that_is_missing() {
    for lost in [Lost::Deleted, Lost::Untracked] {
        let dir = checkout();
        track(dir.path(), "");
        lose(&dir, "Cargo.lock", lost);
        let on_base = [("Cargo.toml", MANIFEST), ("Cargo.lock", LOCKFILE)];
        assert_lost("Cargo.lock", lost, &propose(&dir, &on_base));
    }
}

/// Cargo says nothing about an optional include that is not there.
#[test]
fn a_pull_request_needs_settings_that_are_missing() {
    let include = "include = [{ path = \"../settings/select.toml\", optional = true }]\n";
    let settings = format!("{include}{SETTINGS}");
    let patch = patch_to("'member'");
    let files = [
        ("Cargo.toml", MANIFEST),
        ("Cargo.lock", LOCKFILE),
        (".cargo/config.toml", &settings),
        ("member/Cargo.toml", MEMBER),
        ("settings/select.toml", &patch),
        (".cargo/config", SETTINGS),
    ];
    let prepare = || {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::create_dir(dir.path().join("settings")).expect("directory");
        for (file, content) in &files[..5] {
            fs::write(dir.path().join(file), content).expect(file);
        }
        track(dir.path(), "");
        dir
    };
    for lost in [Lost::Deleted, Lost::Untracked] {
        let dir = prepare();
        lose(&dir, "settings/select.toml", lost);
        assert_lost("settings/select.toml", lost, &propose(&dir, &files[..5]));
    }
    // Cargo would read this one and not `config.toml`
    assert_lost(".cargo/config", Lost::Untracked, &propose(&prepare(), &files));

    let dir = prepare();
    lose(&dir, "settings/select.toml", Lost::Untracked);
    let proposal = propose(&dir, &files[..4]);
    assert!(proposal.succeeded && proposal.has_lockfile, "{}", proposal.printed);
}

/// A project in `app/` that uses the package in `mylib/` next to it. The files are its own
/// manifest and lockfile, and the manifest that an update changes.
fn checkout_with_neighbor() -> (TempDir, [(&'static str, String); 3]) {
    let dir = checkout();
    for file in ["Cargo.toml", "Cargo.lock"] {
        fs::remove_file(dir.path().join(file)).expect("remove file");
    }
    let app = MANIFEST.replace("leaf = \"1.0.0\"", "mylib = { path = \"../mylib\" }");
    package(&dir, "app", &app);
    let mylib = MANIFEST.replace("demo", "mylib");
    package(&dir, "mylib", &mylib);
    fs::write(dir.path().join("app/Cargo.lock"), LOCKFILE).expect("lockfile");
    let lockfile = LOCKFILE.to_owned();
    (dir, [("app/Cargo.toml", app), ("app/Cargo.lock", lockfile), ("mylib/Cargo.toml", mylib)])
}

/// The lockfile of `app` depends on the manifest of `mylib`.
#[test]
fn a_pull_request_needs_the_lockfile_of_a_package_that_uses_the_updated_one() {
    let both = ["app/Cargo.lock", "app/Cargo.toml"];
    for lost in [Lost::Deleted, Lost::Sparse, Lost::Untracked] {
        for missing in [&both[..1], &both[1..], &both] {
            let (dir, files) = checkout_with_neighbor();
            track(dir.path(), "");
            for file in missing {
                lose(&dir, file, lost);
            }
            let Proposal { printed, succeeded, has_branch, has_lockfile } =
                propose(&dir, &files.each_ref().map(|(file, content)| (*file, &**content)));
            let is_deleted = lost != Lost::Untracked;
            assert_eq!([succeeded, has_branch], [is_deleted; 2], "{missing:?}: {printed}");
            assert!(!has_lockfile, "{missing:?}: {printed}");
            let message = if is_deleted {
                "does not update `app/Cargo.lock`"
            } else {
                "'app/Cargo.lock' is on the base"
            };
            assert!(printed.contains(message), "{missing:?}: {printed}");
        }
    }
    let (dir, files) = checkout_with_neighbor();
    track(dir.path(), "");
    let proposal = propose(&dir, &files.each_ref().map(|(file, content)| (*file, &**content)));
    assert!(proposal.succeeded && proposal.has_lockfile, "{}", proposal.printed);
}

/// With a workspace above it, Cargo does not read the lockfile of `app`.
#[test]
fn a_workspace_on_one_side_decides_about_a_lockfile() {
    let workspace = "[workspace]\nmembers = [\"app\", \"mylib\"]\n";
    for (here, ignored, on_base, message) in [
        (workspace, "/Cargo.toml", ABSENT, "on 'Cargo.toml', which Git does not track"),
        (workspace, "", "[workspace]\n", "'Cargo.toml' on the base branch differs"),
        ("", "", workspace, "'Cargo.toml' is on the base branch"),
        (workspace, "", workspace, ""),
        ("", "", ABSENT, ""),
    ] {
        let (dir, files) = checkout_with_neighbor();
        if !here.is_empty() {
            fs::write(dir.path().join("Cargo.toml"), here).expect("workspace");
        }
        track(dir.path(), ignored);
        let mut on_base = vec![("Cargo.toml", on_base)];
        on_base.extend(files.iter().map(|(file, content)| (*file, &**content)));
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&dir, &on_base);
        assert!(printed.contains(message), "{message}: {printed}");
        assert_eq!(succeeded, !message.contains("base branch"), "{message}: {printed}");
        assert_eq!(has_lockfile, here.is_empty() && message.is_empty(), "{message}: {printed}");
        let is_stale = printed.contains("does not update `app/Cargo.lock`");
        assert_eq!(is_stale, message.contains("track"), "{message}: {printed}");
    }
}

/// Of the two names, Cargo reads the first one that exists.
#[test]
fn a_pull_request_needs_both_settings_of_a_cargo_home_in_the_checkout() {
    let patches = SETTINGS.to_owned() + &patch_to("'member'");
    let files = [
        ("Cargo.toml", MANIFEST),
        ("Cargo.lock", LOCKFILE),
        ("member/Cargo.toml", MEMBER),
        (".cargo/config.toml", ABSENT),
        ("cargo-home/config", &patches),
        ("cargo-home/config.toml", SETTINGS),
    ];
    for lost in [None, Some(Lost::Deleted), Some(Lost::Untracked)] {
        let dir = checkout();
        package(&dir, "member", MEMBER);
        fs::remove_dir_all(dir.path().join(".cargo")).expect("remove settings");
        let home = dir.path().join("cargo-home");
        fs::create_dir(&home).expect("directory");
        for (file, content) in &files[4..] {
            fs::write(dir.path().join(file), content).expect("settings");
        }
        track(dir.path(), "");
        if let Some(lost) = lost {
            lose(&dir, "cargo-home/config", lost);
        }
        let proposal = propose_with_home(&dir, &files, Some(&home));
        match lost {
            Some(lost) => assert_lost("cargo-home/config", lost, &proposal),
            None => assert!(proposal.has_lockfile, "{}", proposal.printed),
        }
    }
}

/// Two packages of a workspace can have the same name and other versions.
#[test]
fn a_pull_request_needs_each_version_of_a_package_in_the_lockfile() {
    let workspace = "[workspace]\nmembers = [\"crates/*\"]\nexclude = [\"shared\"]\n";
    let manifest = format!("{MANIFEST}shared = {{ path = \"shared\" }}\n{workspace}");
    let [member, other] = ["0.1.0", "0.2.0"]
        .map(|version| MEMBER.replace("member", "shared").replace("0.1.0", version));
    let entry = |version| format!("\n[[package]]\nname = \"shared\"\nversion = \"{version}\"\n");
    let lockfile = LOCKFILE.replace(" \"leaf\",\n", " \"leaf\",\n \"shared 0.1.0\",\n")
        + "\n[[package]]\nname = \"member\"\nversion = \"0.1.0\"\n"
        + &entry("0.1.0")
        + &entry("0.2.0");
    for has_other in [true, false] {
        let dir = checkout();
        package(&dir, "shared", &member);
        package(&dir, "crates/member", MEMBER);
        if has_other {
            package(&dir, "crates/shared", &other);
        }
        fs::write(dir.path().join("Cargo.toml"), &manifest).expect("manifest");
        fs::write(dir.path().join("Cargo.lock"), &lockfile).expect("lockfile");
        track(dir.path(), "");
        let files = [
            ("Cargo.toml", &*manifest),
            ("Cargo.lock", &lockfile),
            ("shared/Cargo.toml", &member),
            ("crates/member/Cargo.toml", MEMBER),
            ("crates/shared/Cargo.toml", &other),
        ];
        let Proposal { printed, succeeded, has_lockfile, .. } = propose(&dir, &files);
        assert_eq!([succeeded, has_lockfile], [true, has_other], "{printed}");
        let lost = "the package 'shared 0.2.0' of this repository";
        assert_eq!(printed.contains(lost), !has_other, "{printed}");
    }
}

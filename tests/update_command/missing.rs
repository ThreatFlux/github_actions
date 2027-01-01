//! Files that Git tracks or the base branch has, and the checkout does not.

use std::{fs, process::Command};

use tempfile::TempDir;

use super::{
    LOCKFILE, MANIFEST, SETTINGS, checkout,
    packages::{MEMBER, Proposal, package, patch_to, propose},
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

/// The lockfile of `app` depends on the manifest of `mylib`, which is next to it.
#[test]
fn a_pull_request_needs_the_lockfile_of_a_package_that_uses_the_updated_one() {
    let app = MANIFEST.replace("leaf = \"1.0.0\"", "mylib = { path = \"../mylib\" }");
    let mylib = MANIFEST.replace("demo", "mylib");
    let files = [
        ("app/Cargo.toml", &*app),
        ("app/Cargo.lock", LOCKFILE),
        ("app/src/lib.rs", ""),
        ("mylib/Cargo.toml", &mylib),
        ("mylib/src/lib.rs", ""),
    ];
    let prepare = || {
        let dir = checkout();
        for file in ["Cargo.toml", "Cargo.lock"] {
            fs::remove_file(dir.path().join(file)).expect("remove file");
        }
        for (file, content) in files {
            let file = dir.path().join(file);
            fs::create_dir_all(file.parent().expect("parent")).expect("directory");
            fs::write(file, content).expect("file");
        }
        track(dir.path(), "");
        dir
    };
    let on_base = [files[0], files[1], files[3]];
    for lost in [Lost::Deleted, Lost::Sparse, Lost::Untracked] {
        for missing in
            [&["app/Cargo.lock"][..], &["app/Cargo.toml"], &["app/Cargo.lock", "app/Cargo.toml"]]
        {
            let dir = prepare();
            for file in missing {
                lose(&dir, file, lost);
            }
            let Proposal { printed, succeeded, has_branch, has_lockfile } = propose(&dir, &on_base);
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
    let proposal = propose(&prepare(), &on_base);
    assert!(proposal.succeeded && proposal.has_lockfile, "{}", proposal.printed);
}

//! Asks Git which files of the checkout it tracks.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Result, bail, ensure};

use crate::{remote::relative_repository_path, resolver::joined};

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Tracking {
    Tracked,
    Untracked,
    Unknown,
}

pub fn tracking(repo_root: &Path, lockfile: &Path) -> Tracking {
    let code = Command::new("git")
        .args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--"])
        .arg(lockfile)
        .current_dir(repo_root)
        .output()
        .ok()
        .and_then(|output| output.status.code());
    match code {
        Some(0) => Tracking::Tracked,
        Some(1) => Tracking::Untracked,
        _ => Tracking::Unknown,
    }
}

/// The links in the checkout on the way to these files, and the files that they lead to. A file
/// that does not exist is part of it, and one outside of the checkout is not.
pub fn resolved(repo_root: &Path, files: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    let mut all = BTreeSet::new();
    for mut file in files {
        if !file.starts_with(repo_root) {
            file = file.canonicalize().unwrap_or(file);
        }
        // A path through a link goes on from there. Nothing exists behind a circle of links
        while file.starts_with(repo_root) && all.insert(file.clone()) {
            let inside = file.ancestors().take_while(|path| *path != repo_root);
            let Some(link) = inside.filter(|path| path.is_symlink()).last().map(Path::to_path_buf)
            else {
                break;
            };
            let (Ok(target), Ok(rest)) = (link.read_link(), file.strip_prefix(&link)) else {
                break;
            };
            let next = joined(&joined(link.parent().unwrap_or(&link), &target), rest);
            if link != file {
                all.remove(&file);
                all.insert(link);
            }
            file = next;
        }
    }
    all
}

/// The files that Git tracks and the checkout does not have, relative to the repository.
pub fn deleted_files(repo_root: &Path) -> BTreeSet<PathBuf> {
    let output =
        Command::new("git").args(["ls-files", "--deleted", "-z"]).current_dir(repo_root).output();
    // Without Git there are no tracked lockfiles
    output.map_or_else(
        |_| BTreeSet::new(),
        |output| {
            String::from_utf8_lossy(&output.stdout)
                .split('\0')
                .filter(|file| !file.is_empty())
                .map(PathBuf::from)
                .collect()
        },
    )
}

/// Stop if a lockfile may not fit the base branch: a file that only the checkout has can
/// change it, such as a new package or ignored settings, and so can one that is missing here.
pub fn ensure_tracked(
    repo_root: &Path,
    used: &BTreeSet<PathBuf>,
    settings: &BTreeSet<PathBuf>,
    deleted: &BTreeSet<PathBuf>,
) -> Result<()> {
    for file in deleted {
        let is_manifest = file.ends_with("Cargo.toml");
        let is_setting = file.iter().any(|part| part == ".cargo");
        if is_manifest || is_setting || settings.contains(&repo_root.join(file)) {
            bail!(
                "the lockfile can depend on '{}', which Git tracks and the checkout does not have",
                file.display()
            );
        }
    }
    for file in used {
        let file = PathBuf::from(relative_repository_path(repo_root, file)?);
        ensure!(
            tracking(repo_root, &file) == Tracking::Tracked,
            "the lockfile depends on '{}', which Git does not track",
            file.display()
        );
    }
    Ok(())
}

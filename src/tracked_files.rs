//! Asks Git which files of the checkout it tracks.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Result, bail, ensure};

use crate::remote::relative_repository_path;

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
pub fn resolved(repo_root: &Path, files: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    files.iter().flat_map(|file| places_of(repo_root, file)).collect()
}

/// Follow a path like the system: after a link, `..` goes up from the place that it leads to.
fn places_of(repo_root: &Path, file: &Path) -> Vec<PathBuf> {
    /// As on Linux. Nothing exists behind a circle of links.
    const MOST_LINKS: usize = 40;
    let parts_of = |path: &Path| {
        let parts = path.components().rev().map(|part| PathBuf::from(part.as_os_str()));
        parts.collect::<Vec<_>>()
    };
    let (mut places, mut links) = (Vec::new(), 0);
    // The checkout can have another name here, such as a short one on Windows
    let is_root = |path: &&Path| path.canonicalize().is_ok_and(|path| path == repo_root);
    // The outermost: a link in the checkout can lead back to it
    let root = file.ancestors().filter(is_root).last();
    let inside = root.and_then(|root| file.strip_prefix(root).ok());
    let file = inside.map_or_else(|| file.to_path_buf(), |inside| repo_root.join(inside));
    let (mut place, mut rest) = (PathBuf::new(), parts_of(&file));
    while let Some(part) = rest.pop() {
        if part == Path::new(".") {
            continue;
        }
        if part == Path::new("..") {
            place.pop();
            continue;
        }
        // An absolute path replaces the place
        let next = place.join(part);
        match next.read_link() {
            Ok(target) if links < MOST_LINKS => {
                links += 1;
                rest.extend(parts_of(&target));
                places.push(next);
            }
            _ => place = next,
        }
    }
    places.push(place);
    places.retain(|place| place.starts_with(repo_root) && place != repo_root);
    places
}

/// The files that `git ls-files` lists, relative to the repository.
pub fn listed_files(repo_root: &Path, args: &[&str]) -> Vec<PathBuf> {
    let output =
        Command::new("git").args(["ls-files", "-z"]).args(args).current_dir(repo_root).output();
    // Without Git there are no tracked lockfiles
    let names = output.map(|output| output.stdout).unwrap_or_default();
    names.split(|byte| *byte == 0).filter(|file| !file.is_empty()).map(path_of).collect()
}

#[cfg(unix)]
fn path_of(name: &[u8]) -> PathBuf {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    PathBuf::from(OsStr::from_bytes(name))
}

/// Git for Windows names files in UTF-8.
#[cfg(not(unix))]
fn path_of(name: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(name).into_owned())
}

/// The files that Git tracks and the checkout does not have, relative to the repository.
pub fn deleted_files(repo_root: &Path) -> BTreeSet<PathBuf> {
    // Git does not call a file deleted that a sparse checkout leaves out
    let left_out = listed_files(repo_root, &[]).into_iter();
    let left_out = left_out.filter(|file| repo_root.join(file).symlink_metadata().is_err());
    left_out.chain(listed_files(repo_root, &["--deleted"])).collect()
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

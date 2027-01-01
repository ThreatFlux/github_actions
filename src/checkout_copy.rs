//! A private copy of the checkout, in which Cargo works.

use std::{fs, path::Path};

use anyhow::{Context, Result, anyhow};
use walkdir::{DirEntry, WalkDir};

use crate::{cargo::should_scan_entry, model::FileUpdate};

/// Copy the checkout with the updated manifests to a new directory.
pub fn create_copy(
    parent: Option<&Path>,
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
) -> Result<tempfile::TempDir> {
    let copy = temporary_resolver_directory(parent)?;
    copy_checkout(repo_root, copy.path())?;
    let root = copy.path().canonicalize()?;
    for update in manifest_updates {
        // Never by a link of the copy: on Windows, one can share its content with the original
        let original = update.file.canonicalize()?;
        let file = original.strip_prefix(repo_root).ok().map(|inside| copy.path().join(inside));
        // Files with another name are links as well
        let file = file.filter(|file| {
            file.ends_with("Cargo.toml")
                && file.canonicalize().is_ok_and(|file| file.starts_with(&root))
        });
        let file =
            file.with_context(|| format!("'{}' is not in the checkout", update.file.display()))?;
        fs::write(file, &update.updated_content)
            .context("failed to write an updated Cargo manifest")?;
    }
    Ok(copy)
}

/// Give Cargo the whole checkout in the copy. Manifests and lockfiles, which change there,
/// are new files, and a link to a manifest leads to the new one. All others are links, because a
/// configuration can name any of them, such as a package source or a certificate. Cargo reads
/// paths in a file from where its link is.
fn copy_checkout(repo_root: &Path, copy: &Path) -> Result<()> {
    let (mut links, mut skipped) = (Vec::new(), Vec::new());
    // The temporary directory can be in the checkout, and then the copy is as well
    let own_directory = copy.canonicalize()?;
    let entries = WalkDir::new(repo_root).min_depth(1).into_iter().filter_entry(|entry| {
        if entry.path() == own_directory {
            return false;
        }
        let is_scanned = should_scan_entry(entry);
        if !is_scanned && !entry.file_name().to_string_lossy().starts_with('.') {
            skipped.push(entry.path().to_path_buf());
        }
        is_scanned
    });
    for entry in entries {
        let entry = entry.context("failed to list the repository")?;
        let path = entry.path();
        if leads_to_a_copy(&entry) {
            links.push(path.to_path_buf());
            continue;
        }
        copy_entry(&entry, &copy.join(path.strip_prefix(repo_root)?))
            .with_context(|| format!("failed to copy '{}'", path.display()))?;
    }
    // Windows may not allow the link to a directory like `target`. That matters only if Cargo
    // then misses something.
    for directory in &skipped {
        let _ = copy_link(repo_root, copy, directory);
    }
    links.iter().try_for_each(|link| copy_link(repo_root, copy, link))
}

/// Whether this is a link to a directory or a manifest.
fn leads_to_a_copy(entry: &DirEntry) -> bool {
    let path = entry.path();
    let is_manifest = entry.file_name() == "Cargo.toml" && path.is_file();
    path.is_symlink() && (is_manifest || path.is_dir())
}

fn copy_entry(entry: &DirEntry, copied: &Path) -> std::io::Result<()> {
    let path = entry.path();
    if entry.file_type().is_dir() {
        return fs::create_dir(copied);
    }
    if !path.is_file() {
        return Ok(());
    }
    if entry.file_name() == "Cargo.toml" || entry.file_name() == "Cargo.lock" {
        // Without the permissions of the original, which can be read-only
        return fs::read(path).and_then(|content| fs::write(copied, content));
    }
    link_file(path, copied)
}

#[cfg(unix)]
fn link_file(file: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(file, link)
}

/// Windows may not allow symbolic links, and hard links only on the same drive.
#[cfg(windows)]
fn link_file(file: &Path, link: &Path) -> std::io::Result<()> {
    fs::hard_link(file, link).or_else(|_| fs::copy(file, link).map(drop))
}

/// Link to the copy of the same directory or manifest, which has the updated versions, or to
/// the original if it has no copy.
fn copy_link(repo_root: &Path, copy: &Path, link: &Path) -> Result<()> {
    let new_link = copy.join(link.strip_prefix(repo_root)?);
    link.canonicalize()
        .and_then(|original| {
            let copied = original.strip_prefix(repo_root).map(|inside| copy.join(inside));
            let target = copied.ok().filter(|copied| copied.exists()).unwrap_or(original);
            #[cfg(windows)]
            if target.is_dir() {
                return std::os::windows::fs::symlink_dir(target, new_link);
            }
            link_file(&target, &new_link)
        })
        .with_context(|| format!("failed to copy the link '{}'", link.display()))
}

/// A private scratch directory for resolver inputs, including Cargo configuration.
/// Without a `parent` it is in the system's temporary directory.
fn temporary_resolver_directory(parent: Option<&Path>) -> Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".github-actions-maintainer-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Create atomically with owner-only permissions: a copied manifest or Cargo
        // config can be readable even when its original parent directory is private.
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    parent
        .map_or_else(|| builder.tempdir(), |parent| builder.tempdir_in(parent))
        // The error itself names the directory that does not exist.
        .map_err(|error| {
            let parent = parent.map_or_else(
                || String::from("the system's temporary directory"),
                |parent| format!("'{}'", parent.display()),
            );
            anyhow!("failed to create a temporary directory in {parent}: {}", error.kind())
        })
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use crate::FileUpdate;

    /// The copy has a link to the same directory or file outside of the checkout.
    #[test]
    fn a_manifest_behind_a_link_out_of_the_checkout_is_not_written() {
        let directory = tempfile::tempdir().expect("tempdir");
        let root = directory.path().canonicalize().expect("canonical path").join("app");
        let outside = root.with_file_name("outside");
        for path in [&root, &outside] {
            fs::create_dir(path).expect("directory");
        }
        fs::write(outside.join("Cargo.toml"), "old").expect("manifest");
        std::os::unix::fs::symlink("../outside", root.join("linked")).expect("link");
        std::os::unix::fs::symlink("../outside/Cargo.toml", root.join("Cargo.toml")).expect("link");
        fs::create_dir(root.join("member")).expect("directory");
        fs::write(root.join("real.toml"), "old").expect("manifest");
        std::os::unix::fs::symlink("../real.toml", root.join("member/Cargo.toml")).expect("link");
        for file in ["linked/Cargo.toml", "Cargo.toml", "member/Cargo.toml"] {
            let update = FileUpdate { file: root.join(file), updated_content: String::from("new") };
            let error = super::create_copy(root.parent(), &root, &[update]).expect_err("link");
            assert!(error.to_string().contains("is not in the checkout"), "{error}");
        }
        for manifest in [outside.join("Cargo.toml"), root.join("real.toml")] {
            assert_eq!(fs::read_to_string(manifest).expect("manifest"), "old");
        }
    }

    #[test]
    fn resolver_directory_is_private_and_removed_on_drop() {
        use std::os::unix::fs::PermissionsExt;

        let directory = super::temporary_resolver_directory(None).expect("resolver directory");
        let path = directory.path().to_path_buf();
        let mode = directory.path().metadata().expect("metadata").permissions().mode();
        assert_eq!(mode & 0o077, 0, "resolver inputs must not be visible to other users");
        drop(directory);
        assert!(!path.exists());
    }
}

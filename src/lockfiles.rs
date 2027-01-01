//! Refreshes `Cargo.lock` files for changed manifests. Cargo works in a copy, so
//! the checkout stays as it is until every update is known.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use toml_edit::DocumentMut;
use walkdir::WalkDir;

use crate::{
    cargo::should_scan_entry,
    model::FileUpdate,
    remote::relative_repository_path,
    resolver::{
        CargoProblem, Workspace, cargo_home, check_cargo, joined, named_paths, patch_paths,
    },
};

/// What a pull request with manifest updates does with the lockfiles. The
/// lockfiles that it does not change are named relative to the repository.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct LockfilePlan {
    /// The new contents of the lockfiles that change.
    pub updates: Vec<FileUpdate>,
    /// The changed manifests and every refreshed lockfile, as they are in the
    /// checkout. The base branch must have the same contents: the pull request
    /// replaces whole files, and a lockfile that the refresh leaves as it is can
    /// still be older on the base branch.
    pub sources: BTreeMap<PathBuf, String>,
    /// Lockfiles that Git does not track.
    pub untracked: Vec<PathBuf>,
    /// Lockfiles that need a refresh by hand.
    pub stale: Vec<PathBuf>,
    /// Why there are stale lockfiles.
    pub reason: String,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum Tracking {
    Tracked,
    Untracked,
    Unknown,
}

/// Refresh the lockfiles for `manifest_updates` without a change to the checkout.
/// Only lockfiles that Git tracks are part of the result.
pub fn plan_lockfiles(repo_root: &Path, manifest_updates: &[FileUpdate]) -> Result<LockfilePlan> {
    let repo_root = canonical_root(repo_root)?;
    let mut plan = LockfilePlan::default();
    if manifest_updates.is_empty() {
        return Ok(plan);
    }
    let mut manifests = Vec::new();
    let mut reasons = Vec::new();
    for manifest in discover_lockfile_manifests(&repo_root) {
        let lockfile = relative_lockfile(&repo_root, &manifest)?;
        match tracking(&repo_root, &lockfile) {
            Tracking::Tracked => manifests.push(manifest),
            Tracking::Untracked => plan.untracked.push(lockfile),
            Tracking::Unknown => {
                reasons
                    .push(format!("Git could not say whether it tracks '{}'", lockfile.display()));
                plan.stale.push(lockfile);
            }
        }
    }
    match refresh_in_copy(repo_root.parent(), &repo_root, manifest_updates, &manifests) {
        Ok(updates) => {
            plan.updates = updates;
            for manifest in &manifests {
                let lockfile = manifest.with_file_name("Cargo.lock");
                let content = read(&lockfile)?;
                plan.sources.insert(lockfile, content);
            }
        }
        Err(error) => {
            reasons.push(format!("{error:#}"));
            for manifest in &manifests {
                plan.stale.push(relative_lockfile(&repo_root, manifest)?);
            }
        }
    }
    for update in manifest_updates {
        plan.sources.insert(update.file.clone(), read(&update.file)?);
    }
    plan.reason = reasons.join("; ");
    Ok(plan)
}

/// The lockfiles that [`refresh_lockfiles`] handles, relative to the repository.
pub fn find_lockfiles(repo_root: &Path) -> Result<Vec<PathBuf>> {
    let repo_root = canonical_root(repo_root)?;
    let manifests = discover_lockfile_manifests(&repo_root);
    manifests.iter().map(|manifest| relative_lockfile(&repo_root, manifest)).collect()
}

/// The new contents of all lockfiles in the checkout, tracked or not. An error
/// means that no file may be written.
pub fn refresh_lockfiles(
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
) -> Result<Vec<FileUpdate>> {
    let repo_root = canonical_root(repo_root)?;
    if manifest_updates.is_empty() {
        return Ok(Vec::new());
    }
    let manifests = discover_lockfile_manifests(&repo_root);
    if manifests.is_empty() {
        return Ok(Vec::new());
    }
    check_cargo(&repo_root).map_err(|problem| {
        let step = match problem {
            CargoProblem::Missing => "Install cargo, which the container action does not have",
            CargoProblem::Failed(_) => "Correct that",
        };
        anyhow!("cargo updates also refresh Cargo.lock, and {problem}; no file was changed. {step}, or open a pull request instead (`--create-pr`, or `create-pr` in the action)")
    })?;
    refresh_in_copy(repo_root.parent(), &repo_root, manifest_updates, &manifests)
        .context("Cargo.lock could not be refreshed; no file was changed")
}

fn canonical_root(repo_root: &Path) -> Result<PathBuf> {
    repo_root
        .canonicalize()
        .with_context(|| format!("failed to resolve repository root '{}'", repo_root.display()))
}

fn relative_lockfile(repo_root: &Path, manifest: &Path) -> Result<PathBuf> {
    relative_repository_path(repo_root, &manifest.with_file_name("Cargo.lock")).map(PathBuf::from)
}

fn read(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| format!("failed to read '{}'", file.display()))
}

fn tracking(repo_root: &Path, lockfile: &Path) -> Tracking {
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

/// Refresh the lockfiles in a copy below `parent`, or else in the temporary directory.
/// Next to the checkout, Cargo finds the same path dependencies and settings outside of
/// it. That directory can be read-only or part of a workspace, and only then does the
/// temporary directory get a try: a version that is missing here can exist in another
/// source, which the checkout does not use.
fn refresh_in_copy(
    parent: Option<&Path>,
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
    manifests: &[PathBuf],
) -> Result<Vec<FileUpdate>> {
    if manifests.is_empty() {
        return Ok(Vec::new());
    }
    check_cargo(repo_root)?;
    let first = match create_copy(parent, repo_root, manifest_updates) {
        Ok(copy) => match refresh_copy(copy.path(), repo_root, manifest_updates, manifests) {
            Err(error) if is_below_a_manifest(repo_root) => error,
            result => return result,
        },
        Err(error) => error,
    };
    let first = format!("{first:#}");
    if let Some(settings) = settings_above(repo_root) {
        bail!(
            "{first}\nA copy in the system's temporary directory would not use '{}'",
            settings.display()
        );
    }
    create_copy(None, repo_root, manifest_updates)
        .and_then(|copy| refresh_copy(copy.path(), repo_root, manifest_updates, manifests))
        .map_err(|last| {
            let last = format!("{last:#}");
            if first == last {
                return anyhow!(last);
            }
            anyhow!("{last}\nBefore that, a copy next to the checkout failed: {first}")
        })
}

/// Whether the checkout is in the directory of another manifest. That can be a workspace
/// which leaves the checkout out by its name, and so would claim a copy next to it.
fn is_below_a_manifest(repo_root: &Path) -> bool {
    repo_root.ancestors().skip(1).any(|directory| directory.join("Cargo.toml").is_file())
}

/// A file above the checkout that changes what Cargo does in it. Cargo's home directory
/// does not count, because Cargo reads its configuration everywhere.
fn settings_above(repo_root: &Path) -> Option<PathBuf> {
    let home = cargo_home().and_then(|home| home.canonicalize().ok());
    repo_root
        .ancestors()
        .skip(1)
        .flat_map(|directory| {
            [".cargo/config.toml", ".cargo/config", "rust-toolchain.toml", "rust-toolchain"]
                .map(|name| directory.join(name))
        })
        .filter(|file| file.is_file())
        .find(|file| file.parent().and_then(|place| place.canonicalize().ok()) != home)
}

/// Copy the checkout with the updated manifests to a new directory.
fn create_copy(
    parent: Option<&Path>,
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
) -> Result<tempfile::TempDir> {
    let copy = temporary_resolver_directory(parent)?;
    copy_checkout(repo_root, copy.path())?;
    for update in manifest_updates {
        let file = copy.path().join(relative_repository_path(repo_root, &update.file)?);
        fs::write(file, &update.updated_content)
            .context("failed to write an updated Cargo manifest")?;
    }
    Ok(copy)
}

/// Refresh the lockfiles in the copy, and return those that differ from the checkout.
fn refresh_copy(
    copy: &Path,
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
    manifests: &[PathBuf],
) -> Result<Vec<FileUpdate>> {
    let overrides = check_configurations(repo_root, copy, manifests)?;
    let outdated = manifest_updates
        .iter()
        .map(|update| update.file.canonicalize())
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    let mut updates = Vec::new();
    for manifest in manifests {
        let copied = copy.join(relative_repository_path(repo_root, manifest)?);
        let is_refreshed =
            refresh_workspace(copy, &copied, &outdated, &overrides).map_err(|error| {
                // The copy is gone when the message is read.
                let [copy, root] = [copy, repo_root].map(|path| path.display().to_string());
                let manifest = manifest.strip_prefix(repo_root).unwrap_or(manifest).display();
                let error = format!("{error:#}").replace(as_printed(&copy), as_printed(&root));
                anyhow!("cargo update failed for '{manifest}': {error}")
            })?;
        if !is_refreshed {
            continue;
        }
        let file = manifest.with_file_name("Cargo.lock");
        let updated_content = read(&copied.with_file_name("Cargo.lock"))?;
        if updated_content != read(&file)? {
            updates.push(FileUpdate { file, updated_content });
        }
    }
    Ok(updates)
}

/// Refresh the lockfile next to a manifest in the copy. Returns whether Cargo reads it: a
/// workspace has one lockfile, and a member can still have an old one.
fn refresh_workspace(
    copy: &Path,
    manifest: &Path,
    outdated: &BTreeSet<PathBuf>,
    overrides: &[PathBuf],
) -> Result<bool> {
    let workspace = Workspace::of(manifest)?;
    let root = workspace.root.canonicalize()?;
    ensure!(
        root.starts_with(copy.canonicalize()?),
        "the workspace in '{}' is outside of the checkout",
        root.display()
    );
    if manifest.canonicalize()?.parent() != Some(&root) {
        return Ok(false);
    }
    workspace.ensure_current(outdated, overrides)?;
    workspace.update().map(|()| true)
}

/// Give Cargo the whole checkout in the copy. Manifests and lockfiles, which change there,
/// are new files. All others are links, because a configuration can name any of them, such as
/// a package source or a certificate. Cargo reads paths in a file from where its link is.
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
        let copied = copy.join(path.strip_prefix(repo_root)?);
        let is_changed = matches!(entry.file_name().to_str(), Some("Cargo.toml" | "Cargo.lock"));
        if entry.file_type().is_dir() {
            fs::create_dir(&copied)
        } else if path.is_dir() {
            links.push(path.to_path_buf());
            continue;
        } else if !path.is_file() {
            continue;
        } else if is_changed {
            // Without the permissions of the original, which can be read-only
            fs::read(path).and_then(|content| fs::write(&copied, content))
        } else {
            link_file(path, &copied)
        }
        .with_context(|| format!("failed to copy '{}'", path.display()))?;
    }
    // Windows may not allow the link to a directory like `target`. That matters only if Cargo
    // then misses something.
    for directory in &skipped {
        let _ = copy_directory_link(repo_root, copy, directory);
    }
    links.iter().try_for_each(|link| copy_directory_link(repo_root, copy, link))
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

/// The configuration in a directory of Cargo, where `config` comes before `config.toml`.
fn configuration_in(directory: &Path) -> Option<PathBuf> {
    ["config", "config.toml"]
        .map(|name| directory.join(name))
        .into_iter()
        .find(|file| file.is_file())
}

/// The directories of overrides and patches that Cargo finds from the copy. It reads the
/// configuration in each directory above a manifest, also outside of the checkout, and the
/// one in its home directory.
fn check_configurations(
    repo_root: &Path,
    copy: &Path,
    manifests: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    let directories = manifests.iter().flat_map(|manifest| manifest.ancestors().skip(1));
    let configurations = directories
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter_map(|directory| configuration_in(&directory.join(".cargo")))
        .map(|file| {
            // One outside of the checkout is the same for the copy, but can name a package in it
            let copied = file.strip_prefix(repo_root).map(|inside| copy.join(inside));
            (file.clone(), copied.unwrap_or(file))
        })
        .collect();
    let (mut packages, patches) = configured_packages(configurations)?;
    packages.extend(patches);
    let Some(home) = cargo_home() else {
        return Ok(packages);
    };
    // Cargo does not read the copy of its home directory if that is in the checkout
    let configuration = configuration_in(&home).map(|file| (file.clone(), file));
    let (overrides, patches) = configured_packages(configuration.into_iter().collect())?;
    packages.extend(overrides);
    // If the home directory is the `.cargo` above every manifest, the same patches in the
    // copy come first. Lists of overrides are joined.
    let above = home.parent().filter(|_| home.ends_with(".cargo"));
    let above = above.and_then(|above| above.canonicalize().ok());
    if !above.is_some_and(|above| manifests.iter().all(|file| file.starts_with(&above))) {
        packages.extend(patches);
    }
    Ok(packages)
}

/// The overrides and the patches of configurations, and of the files that they include. Each
/// comes with the path that Cargo reads from the copy. Stop if that does not have a file or
/// directory which the original names: Cargo says nothing if an optional include or the path
/// of an override is missing, and could then use another source than in the checkout.
fn configured_packages(mut files: Vec<(PathBuf, PathBuf)>) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut overrides, mut patches) = (Vec::new(), Vec::new());
    let mut seen = BTreeSet::new();
    while let Some((file, copied)) = files.pop() {
        // Cargo reports a file that it cannot read
        let Some(document) =
            fs::read_to_string(&file).ok().and_then(|text| text.parse::<DocumentMut>().ok())
        else {
            continue;
        };
        if !seen.insert(file.clone()) {
            continue;
        }
        let pairs_of = |levels: usize, names: Vec<String>| {
            let pair_of = |name: String| {
                // Cargo reads paths in a linked file from where the link is
                let [named, copied] = [&file, &copied].map(|file| {
                    joined(file.ancestors().nth(levels).unwrap_or(file), Path::new(&name))
                });
                ensure!(
                    copied.exists() || !named.exists(),
                    "the Cargo configuration '{}' names '{name}', which a copy of the checkout does not have",
                    file.display()
                );
                Ok((named, copied))
            };
            names.into_iter().map(pair_of).collect::<Result<Vec<_>>>()
        };
        // Paths of packages start from the directory above the one of the file
        let included = pairs_of(1, named_paths(document.get("include")))?;
        let overriding = pairs_of(2, named_paths(document.get("paths")))?;
        let patching = pairs_of(2, patch_paths(&document))?;
        files.extend(included);
        overrides.extend(overriding.into_iter().map(|(_, copied)| copied));
        patches.extend(patching.into_iter().map(|(_, copied)| copied));
    }
    Ok((overrides, patches))
}

/// Link to the copy of the same directory, which has the updated manifests, or to the
/// directory itself if it has no copy.
fn copy_directory_link(repo_root: &Path, copy: &Path, link: &Path) -> Result<()> {
    let new_link = copy.join(link.strip_prefix(repo_root)?);
    link.canonicalize()
        .and_then(|directory| {
            let copied = directory.strip_prefix(repo_root).map(|inside| copy.join(inside));
            let target = copied.ok().filter(|copied| copied.is_dir()).unwrap_or(directory);
            #[cfg(unix)]
            return std::os::unix::fs::symlink(target, new_link);
            #[cfg(windows)]
            return std::os::windows::fs::symlink_dir(target, new_link);
        })
        .with_context(|| format!("failed to copy the directory link '{}'", link.display()))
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

/// A path as Cargo prints it. On Windows, a canonical path starts with `\\?\`, which
/// Cargo leaves out.
fn as_printed(path: &str) -> &str {
    path.strip_prefix("\\\\?\\").unwrap_or(path)
}

fn discover_lockfile_manifests(repo_root: &Path) -> Vec<PathBuf> {
    WalkDir::new(repo_root)
        .into_iter()
        .filter_entry(should_scan_entry)
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_file() && entry.file_name() == "Cargo.lock")
        .map(|entry| entry.path().with_file_name("Cargo.toml"))
        .filter(|manifest| manifest.exists())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crate::FileUpdate;

    #[test]
    fn a_failure_in_both_places_names_both_causes() {
        let checkout = tempfile::tempdir().expect("tempdir");
        let root = checkout.path().canonicalize().expect("canonical path");
        let manifest = root.join("Cargo.toml");
        let content =
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n[dependencies]\nleaf = \"1.1.0\"\n";
        fs::write(&manifest, content).expect("manifest");
        fs::write(root.join("Cargo.lock"), "version = 4\n").expect("lockfile");
        fs::create_dir_all(root.join("src")).expect("directory");
        fs::write(root.join("src/lib.rs"), "").expect("library");
        // An empty source: Cargo finds no version, without a network.
        fs::create_dir_all(root.join(".cargo")).expect("directory");
        let source = "[source.crates-io]\nreplace-with = \"local\"\n[source.local]\ndirectory = \"vendor\"\n";
        fs::write(root.join(".cargo/config.toml"), source).expect("configuration");
        let update = FileUpdate { file: manifest.clone(), updated_content: content.to_owned() };

        let missing = root.join("missing");
        let error = super::refresh_in_copy(Some(&missing), &root, &[update], &[manifest])
            .expect_err("no directory and no version")
            .to_string();
        assert!(error.starts_with("cargo update failed for 'Cargo.toml'"), "{error}");
        assert!(error.contains("`leaf`"), "{error}");
        assert!(error.contains("failed to create a temporary directory in"), "{error}");
        assert!(!error.contains(".github-actions-maintainer-"), "{error}");
    }

    #[test]
    fn a_read_only_parent_does_not_hide_its_settings() {
        let parent = tempfile::tempdir().expect("tempdir");
        let root = parent.path().canonicalize().expect("canonical path").join("app");
        fs::create_dir_all(root.with_file_name(".cargo")).expect("directory");
        fs::create_dir_all(&root).expect("directory");
        fs::write(root.with_file_name(".cargo").join("config.toml"), "").expect("configuration");
        let manifest = root.join("Cargo.toml");

        let missing = root.join("missing");
        let error = super::refresh_in_copy(Some(&missing), &root, &[], &[manifest])
            .expect_err("no directory")
            .to_string();
        assert!(error.starts_with("failed to create a temporary directory in"), "{error}");
        assert!(error.contains("would not use") && error.contains("config.toml"), "{error}");
    }

    #[test]
    fn canonical_windows_paths_are_named_as_cargo_prints_them() {
        assert_eq!(super::as_printed(r"\\?\C:\work\demo"), r"C:\work\demo");
        assert_eq!(super::as_printed("/work/demo"), "/work/demo");
    }

    #[cfg(unix)]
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

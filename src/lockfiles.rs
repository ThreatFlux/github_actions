//! Refreshes `Cargo.lock` files for changed manifests. Cargo works in a copy, so
//! the checkout stays as it is until every update is known.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use walkdir::WalkDir;

use crate::{
    base_files::BaseFiles,
    cargo::should_scan_entry,
    cargo_configuration::{Paths, check_configurations, is_same_from},
    checkout_copy::create_copy,
    model::FileUpdate,
    package_sources::PackageSources,
    remote::{relative_repository_path, with_slashes},
    resolver::{CargoProblem, Workspace, cargo_home, check_cargo, local_packages},
    tracked_files::{Tracking, deleted_files, ensure_tracked, resolved, tracking},
};

/// What a pull request with manifest updates does with the lockfiles. The
/// lockfiles that it does not change are named relative to the repository.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct LockfilePlan {
    /// The new contents of the lockfiles that change.
    pub updates: Vec<FileUpdate>,
    /// The changed manifests, every refreshed lockfile and the files of the
    /// repository that Cargo read for it, as they are in the checkout. The base
    /// branch must have the same contents: the pull request replaces whole files,
    /// and a lockfile has to fit the manifests that it does not change.
    pub sources: BTreeMap<PathBuf, String>,
    /// More that must be the same on the base branch: links to those files, settings that Git
    /// does not track in the checkout, and the lockfiles that this plan covers.
    pub base: BaseFiles,
    /// Lockfiles that Git does not track.
    pub untracked: Vec<PathBuf>,
    /// Lockfiles that need a refresh by hand.
    pub stale: Vec<PathBuf>,
    /// Why there are stale lockfiles.
    pub reason: String,
}

impl LockfilePlan {
    /// The base branch must have this file or link of the checkout. It must not have one that
    /// Git does not track here, because Cargo could read something else there.
    fn compare(&mut self, repo_root: &Path, file: PathBuf) -> Result<()> {
        let path = relative_repository_path(repo_root, &file)?;
        if file.is_dir() && !file.is_symlink() {
            return Ok(());
        }
        if tracking(repo_root, Path::new(&path)) != Tracking::Tracked {
            self.base.absent.insert(file);
        } else if let Ok(target) = file.read_link() {
            self.base.links.insert(file, target.into_os_string().into_encoded_bytes());
        } else {
            let content = read(&file)?;
            self.sources.insert(file, content);
        }
        Ok(())
    }

    /// The lockfiles next to these manifests need a refresh by hand.
    fn add_stale(&mut self, repo_root: &Path, manifests: &[PathBuf]) -> Result<()> {
        for manifest in manifests {
            self.stale.push(relative_lockfile(repo_root, manifest)?);
        }
        Ok(())
    }
}

/// The lockfiles of a copy that differ from the checkout, and the files of the checkout that
/// decide on them: manifests, and configurations that lead to patches, overrides or sources.
#[derive(Debug, Default)]
struct Refresh {
    updates: Vec<FileUpdate>,
    sources: BTreeSet<PathBuf>,
    /// Every place in the checkout where Cargo looks for its configuration, and those above a
    /// manifest where it finds no workspace.
    settings: BTreeSet<PathBuf>,
    /// The package sources, as the checkout names them, and whether each is a local registry.
    packages: BTreeSet<(PathBuf, bool)>,
    /// Packages of the repository, with their versions, that are only in the lockfiles of the
    /// checkout.
    lost: BTreeSet<String>,
}

impl Refresh {
    /// Stop if the lockfiles can depend on something that a pull request cannot have. Returns
    /// the packages in the checkout that Cargo read, and the links to them.
    fn check(
        &self,
        repo_root: &Path,
        deleted: &BTreeSet<PathBuf>,
    ) -> Result<(PackageSources, BTreeSet<PathBuf>)> {
        // Cargo read nothing without a lockfile
        if !self.sources.is_empty() {
            ensure_tracked(repo_root, &self.sources, &self.settings, deleted)?;
            // Their names have to fit those on GitHub
            for file in &self.settings {
                relative_repository_path(repo_root, file)?;
            }
        }
        PackageSources::read(repo_root, &self.packages)
    }
}

/// Refresh the lockfiles for `manifest_updates` without a change to the checkout.
/// Only lockfiles that Git tracks are part of the result.
pub fn plan_lockfiles(repo_root: &Path, manifest_updates: &[FileUpdate]) -> Result<LockfilePlan> {
    let repo_root = canonical_root(repo_root)?;
    let mut plan = LockfilePlan::default();
    if manifest_updates.is_empty() {
        return Ok(plan);
    }
    let mut reasons = Vec::new();
    let deleted = deleted_files(&repo_root);
    let manifests = sort_lockfiles(&repo_root, &deleted, &mut plan, &mut reasons)?;
    let covered = manifests.iter().map(|manifest| relative_lockfile(&repo_root, manifest));
    let covered = covered.chain(plan.stale.iter().cloned().map(Ok)).collect::<Result<Vec<_>>>()?;
    // GitHub lists a name that is not UTF-8 in this way too
    let covered = covered.iter().map(|file| file.to_string_lossy().into_owned().into()).collect();
    plan.base.lockfiles = Some(covered);
    plan.base.converts_line_ends = true;
    let refresh = refresh_in_copy(repo_root.parent(), &repo_root, manifest_updates, &manifests)
        .and_then(|refresh| {
            let packages = refresh.check(&repo_root, &deleted)?;
            Ok((refresh, packages))
        });
    match refresh {
        Ok((refresh, (packages, links))) => {
            plan.base.packages = packages;
            let lockfiles = manifests.iter().map(|manifest| manifest.with_file_name("Cargo.lock"));
            for file in lockfiles.chain(refresh.sources).chain(refresh.settings).chain(links) {
                plan.compare(&repo_root, file)?;
            }
            if let Some(package) = refresh.lost.first() {
                // If nothing that Cargo read differs on the base branch, the checkout can still
                // miss a package there
                reasons.push(format!("the lockfile has the package '{package}' of this repository, which Cargo does not use in the checkout"));
                plan.add_stale(&repo_root, &manifests)?;
            } else {
                plan.updates = refresh.updates;
            }
        }
        Err(error) => {
            reasons.push(format!("{error:#}"));
            plan.add_stale(&repo_root, &manifests)?;
        }
    }
    for update in manifest_updates {
        plan.sources.insert(update.file.clone(), read(&update.file)?);
    }
    plan.reason = reasons.join("; ");
    Ok(plan)
}

/// Put the lockfiles in the plan that it does not refresh, and return the manifests next to
/// the others.
fn sort_lockfiles(
    repo_root: &Path,
    deleted: &BTreeSet<PathBuf>,
    plan: &mut LockfilePlan,
    reasons: &mut Vec<String>,
) -> Result<Vec<PathBuf>> {
    let mut manifests = Vec::new();
    for manifest in discover_lockfile_manifests(repo_root) {
        let lockfile = relative_lockfile(repo_root, &manifest)?;
        match tracking(repo_root, &lockfile) {
            Tracking::Tracked => manifests.push(manifest),
            Tracking::Untracked => plan.untracked.push(lockfile),
            Tracking::Unknown => {
                reasons
                    .push(format!("Git could not say whether it tracks '{}'", lockfile.display()));
                plan.stale.push(lockfile);
            }
        }
    }
    for file in
        deleted.iter().filter(|file| file.ends_with("Cargo.lock") || file.ends_with("Cargo.toml"))
    {
        // Without one of the two, the other is still on the base branch
        // As the others: Windows would print another separator
        let [lockfile, manifest] =
            ["Cargo.lock", "Cargo.toml"].map(|name| as_in_git(&file.with_file_name(name)));
        let is_tracked = |file: &PathBuf| tracking(repo_root, file) == Tracking::Tracked;
        if !plan.stale.contains(&lockfile) && is_tracked(&lockfile) && is_tracked(&manifest) {
            reasons.push(format!("the checkout does not have '{}'", file.display()));
            plan.stale.push(lockfile);
        }
    }
    Ok(manifests)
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
        .map(|refresh| refresh.updates)
        .context("Cargo.lock could not be refreshed; no file was changed")
}

fn canonical_root(repo_root: &Path) -> Result<PathBuf> {
    repo_root
        .canonicalize()
        .with_context(|| format!("failed to resolve repository root '{}'", repo_root.display()))
}

fn relative_lockfile(repo_root: &Path, manifest: &Path) -> Result<PathBuf> {
    Ok(as_in_git(manifest.with_file_name("Cargo.lock").strip_prefix(repo_root)?))
}

/// A path with slashes. One that is not UTF-8 stays as it is, so that a warning can name it.
fn as_in_git(path: &Path) -> PathBuf {
    with_slashes(path).map_or_else(|_| path.to_path_buf(), PathBuf::from)
}

fn read(file: &Path) -> Result<String> {
    fs::read_to_string(file).with_context(|| format!("failed to read '{}'", file.display()))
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
) -> Result<Refresh> {
    if manifests.is_empty() {
        return Ok(Refresh::default());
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
    if let Some(settings) = settings_above(repo_root).first() {
        bail!(
            "{first}\nA copy in the system's temporary directory would not use '{}'",
            settings.display()
        );
    }
    create_copy(None, repo_root, manifest_updates)
        .and_then(|copy| {
            // That directory can be in the checkout, which has the same settings as its copy
            let own = SETTINGS.map(|name| repo_root.join(name));
            let above = settings_above(&copy.path().canonicalize()?);
            if let Some(settings) = above.iter().find(|file| !own.contains(file)) {
                bail!(
                    "a copy in the system's temporary directory would use '{}', which the checkout does not",
                    settings.display()
                );
            }
            refresh_copy(copy.path(), repo_root, manifest_updates, manifests)
        })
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

const SETTINGS: [&str; 4] =
    [".cargo/config.toml", ".cargo/config", "rust-toolchain.toml", "rust-toolchain"];

/// The files above a directory that change what Cargo does in it. The configuration in its home
/// directory does not count, because Cargo reads that everywhere. With a link to it, paths in it
/// can lead to another place than from there, and then it counts.
fn settings_above(directory: &Path) -> Vec<PathBuf> {
    let home = cargo_home();
    let is_in_home = |file: &PathBuf| {
        let (Some(home), Some(place), Some(name)) = (&home, file.parent(), file.file_name()) else {
            return false;
        };
        place.ends_with(".cargo")
            && place.canonicalize().ok() == home.canonicalize().ok()
            && is_same_from(file, &home.join(name))
    };
    directory
        .ancestors()
        .skip(1)
        .flat_map(|above| SETTINGS.map(|name| above.join(name)))
        .filter(|file| file.is_file() && !is_in_home(file))
        .collect()
}

/// Refresh the lockfiles in the copy.
fn refresh_copy(
    copy: &Path,
    repo_root: &Path,
    manifest_updates: &[FileUpdate],
    manifests: &[PathBuf],
) -> Result<Refresh> {
    let (named, mut settings) = check_configurations(repo_root, copy, manifests)?;
    ensure!(
        named.is_empty() || !copy.canonicalize()?.starts_with(repo_root),
        "the temporary directory is in the checkout, where Cargo finds the same patches and overrides twice"
    );
    let outdated = manifest_updates
        .iter()
        .map(|update| update.file.canonicalize())
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    settings.ensure_current(&outdated)?;
    let (mut updates, mut sources) = (Vec::new(), settings.deciding);
    let mut lost = BTreeSet::new();
    for manifest in manifests {
        let copied = copy.join(manifest.strip_prefix(repo_root)?);
        let (is_read, used) =
            refresh_workspace((repo_root, manifest), (copy, &copied), &outdated, &named).map_err(
                |error| {
                    // The copy is gone when the message is read.
                    let [copy, root] = [copy, repo_root].map(|path| path.display().to_string());
                    let manifest = manifest.strip_prefix(repo_root).unwrap_or(manifest).display();
                    let error = format!("{error:#}").replace(as_printed(&copy), as_printed(&root));
                    anyhow!("cargo update failed for '{manifest}': {error}")
                },
            )?;
        sources.extend(used);
        if !is_read {
            continue;
        }
        let file = manifest.with_file_name("Cargo.lock");
        ensure!(
            !file.is_symlink(),
            "'{}' is a symbolic link, which cannot be refreshed here; replace it with a file",
            relative_repository_path(repo_root, &file)?
        );
        let updated_content = read(&copied.with_file_name("Cargo.lock"))?;
        let content = read(&file)?;
        lost.extend(&local_packages(&content) - &local_packages(&updated_content));
        if updated_content != content {
            updates.push(FileUpdate { file, updated_content });
        }
    }
    add_workspaces_above(repo_root, &mut sources, &mut settings.all);
    let [sources, places] = [sources, settings.all].map(|files| resolved(repo_root, &files));
    Ok(Refresh { updates, sources, settings: places, packages: settings.sources, lost })
}

/// Add the manifests in the directories above these, and the places without one. Cargo looks for
/// a workspace there, which decides on the lockfile that it reads.
fn add_workspaces_above(
    repo_root: &Path,
    manifests: &mut BTreeSet<PathBuf>,
    absent: &mut BTreeSet<PathBuf>,
) {
    let (above, none) = manifests
        .iter()
        .filter(|file| file.ends_with("Cargo.toml"))
        .flat_map(|manifest| manifest.ancestors().skip(2))
        .filter(|directory| directory.starts_with(repo_root))
        .map(|directory| directory.join("Cargo.toml"))
        .partition::<Vec<_>, _>(|manifest| manifest.is_file());
    manifests.extend(above);
    absent.extend(none);
}

/// Refresh the lockfile next to a manifest in the copy, if Cargo reads it: a workspace has one
/// lockfile, and a member can still have an old one. Return whether it does, and the manifests
/// of the checkout that decide on that and on the lockfile. Each pair is a directory with its
/// manifest, and the paths in `named` start from those.
fn refresh_workspace(
    (repo_root, original): (&Path, &Path),
    (copy, manifest): (&Path, &Path),
    outdated: &BTreeSet<PathBuf>,
    named: &[Paths],
) -> Result<(bool, Vec<PathBuf>)> {
    let (workspace, in_original) = (Workspace::of(manifest)?, Workspace::of(original)?);
    let (real_copy, root) = (copy.canonicalize()?, workspace.root.canonicalize()?);
    // A workspace above the checkout can have it as a member, and then Cargo reads the lockfile
    // there. A copy of a member elsewhere is a package of its own.
    let real_root = in_original.root.canonicalize()?;
    for (root, place) in [(&root, &*real_copy), (&real_root, repo_root)] {
        ensure!(
            root.starts_with(place),
            "the workspace in '{}' is outside of the checkout",
            root.display()
        );
    }
    ensure!(
        root.strip_prefix(&real_copy)? == real_root.strip_prefix(repo_root)?,
        "a copy of the checkout would use another workspace than the one in '{}'",
        real_root.display()
    );
    let roots = [copy, &real_copy].map(|path| path.display().to_string());
    let in_checkout = |file: PathBuf| {
        let inside = inside_of(&file, &roots).map(|inside| repo_root.join(inside));
        inside.unwrap_or(file)
    };
    let manifest_of_root = workspace.root.join("Cargo.toml");
    // The manifest itself can be a link to one in another directory
    if manifest.parent().and_then(|directory| directory.canonicalize().ok()) != Some(root) {
        return Ok((false, vec![original.to_path_buf(), in_checkout(manifest_of_root)]));
    }
    let copied = named.iter().map(|(_, copied)| copied.clone()).collect();
    let used = workspace.manifests(outdated, copied)?;
    if real_copy.parent() != repo_root.parent() {
        // Relative paths can lead to another package with the same name from there
        let named = named.iter().map(|(named, _)| named.clone()).collect();
        let known = in_original.manifests(&BTreeSet::new(), named)?;
        let [used, known] = [&used, &known].map(|files| {
            files.iter().filter_map(|file| file.canonicalize().ok()).collect::<BTreeSet<_>>()
        });
        if let Some(other) = (&used - &known).iter().find(|file| !file.starts_with(&real_copy)) {
            bail!(
                "a copy in the system's temporary directory would use '{}', which the checkout does not",
                other.display()
            );
        }
    }
    workspace.update()?;
    Ok((true, used.into_iter().map(in_checkout).collect()))
}

/// The rest of a path in a directory with these names, each also as Cargo prints it.
fn inside_of<'a>(file: &'a Path, names: &[String]) -> Option<&'a Path> {
    let names = names.iter().flat_map(|name| [name.as_str(), as_printed(name)]);
    names.into_iter().find_map(|name| file.strip_prefix(name).ok())
}

/// A path as Cargo prints it. On Windows, a canonical path starts with `\\?\`, which
/// Cargo leaves out.
fn as_printed(path: &str) -> &str {
    path.strip_prefix("\\\\?\\").unwrap_or(path)
}

/// The manifests next to a lockfile, which can be a link.
fn discover_lockfile_manifests(repo_root: &Path) -> Vec<PathBuf> {
    WalkDir::new(repo_root)
        .into_iter()
        .filter_entry(should_scan_entry)
        .filter_map(std::result::Result::ok)
        .filter(|entry| !entry.file_type().is_dir() && entry.file_name() == "Cargo.lock")
        .map(|entry| entry.path().with_file_name("Cargo.toml"))
        .filter(|manifest| manifest.exists())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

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

    /// Cargo names a path dependency without the start of a canonical path.
    #[test]
    fn a_printed_path_is_in_the_canonical_directory() {
        let root = if cfg!(windows) { r"\\?\C:\work\copy" } else { "/work/copy" };
        let inside = Path::new("member").join("Cargo.toml");
        for root_of_file in [root, super::as_printed(root)] {
            let file = Path::new(root_of_file).join(&inside);
            assert_eq!(super::inside_of(&file, &[root.to_owned()]), Some(&*inside));
            assert_eq!(super::inside_of(&file, &[String::from("other")]), None);
        }
    }
}

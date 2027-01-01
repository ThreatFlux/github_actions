//! The package sources in the checkout, such as a `vendor` directory. Cargo takes the
//! dependencies and the checksum of a package from there, so they decide on a lockfile.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use walkdir::WalkDir;

use crate::{
    github::source::SourceEntry,
    remote::relative_repository_path,
    tracked_files::{listed_files, resolved},
};

/// The files that Cargo reads in package sources for a lockfile. All paths are relative to the
/// repository.
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct PackageSources {
    /// Each with whether it is a local registry. One can be both.
    directories: BTreeSet<(String, bool)>,
    /// The hash that Git gives to each file.
    files: BTreeMap<String, String>,
    links: BTreeSet<String>,
}

impl PackageSources {
    /// Read the sources in these `directories`, without those outside of the checkout. Also
    /// returns the symbolic links on the way to their files. Stop if Git does not track one of
    /// them, because the base branch then does not have it.
    pub fn read(
        repo_root: &Path,
        directories: &BTreeSet<(PathBuf, bool)>,
    ) -> Result<(Self, BTreeSet<PathBuf>)> {
        let mut sources = Self::default();
        let mut used = BTreeSet::new();
        for (directory, is_registry) in directories {
            let Ok(real) = directory.canonicalize() else { continue };
            if real == repo_root {
                sources.directories.insert((String::new(), *is_registry));
            } else if real.starts_with(repo_root) {
                let real = relative_repository_path(repo_root, &real)?;
                sources.directories.insert((real, *is_registry));
            }
            used.extend(files_in(directory, *is_registry));
        }
        let places = resolved(repo_root, &used);
        let (links, files) =
            places.into_iter().partition::<BTreeSet<_>, _>(|file| file.is_symlink());
        if files.is_empty() && links.is_empty() {
            return Ok((sources, links));
        }
        let relative = |files: &BTreeSet<PathBuf>| {
            files
                .iter()
                .map(|file| relative_repository_path(repo_root, file))
                .collect::<Result<_>>()
        };
        let files: BTreeSet<String> = relative(&files)?;
        sources.links = relative(&links)?;
        let tracked = listed_files(repo_root, &[]).into_iter().collect::<BTreeSet<_>>();
        if let Some(file) =
            sources.links.iter().chain(&files).find(|file| !tracked.contains(Path::new(file)))
        {
            bail!("the lockfile depends on '{file}', which Git does not track");
        }
        let hashes = hashes_of(repo_root, &files)?;
        sources.files = files.into_iter().zip(hashes).collect();
        Ok((sources, links))
    }

    /// Stop if the base branch, which has `files`, has other packages in these sources.
    pub fn ensure_same(&self, files: &[SourceEntry]) -> Result<()> {
        let on_base =
            files.iter().map(|file| (file.path.as_str(), file)).collect::<BTreeMap<_, _>>();
        for (path, hash) in &self.files {
            ensure!(
                on_base.get(path.as_str()).is_some_and(|file| !file.is_link() && file.sha == *hash),
                "'{path}' in a package source is not the same on the base branch as in the checkout; bring the checkout up to date with it and run again"
            );
        }
        let is_other = |file: &&SourceEntry| {
            let is_known = self.files.contains_key(&file.path) || self.links.contains(&file.path);
            !is_known
                && self
                    .directories
                    .iter()
                    .any(|(directory, is_registry)| is_read(directory, *is_registry, file))
        };
        if let Some(file) = files.iter().find(is_other) {
            bail!(
                "'{}' is in a package source on the base branch and not in the checkout; bring the checkout up to date with it and run again",
                file.path
            );
        }
        Ok(())
    }
}

/// The names of the files in the directory of a package that matter here. The rest of a package
/// does not change a lockfile.
const PACKAGE_FILES: [&str; 2] = ["Cargo.toml", ".cargo-checksum.json"];

/// The files that Cargo reads in the directory of a package source. That has a directory for
/// each package, and a local registry has an index next to the archives of the packages.
fn files_in(source: &Path, is_registry: bool) -> Vec<PathBuf> {
    let entries = source.read_dir().into_iter().flatten().filter_map(Result::ok);
    // Cargo leaves out hidden directories
    let entries = entries.filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."));
    let entries = entries.map(|entry| entry.path());
    if is_registry {
        let index = WalkDir::new(source.join("index")).follow_links(true).into_iter();
        let index = index.filter_map(Result::ok).filter(|entry| entry.file_type().is_file());
        let archives = entries.filter(|path| is_archive(path));
        return index.map(walkdir::DirEntry::into_path).chain(archives).collect();
    }
    let files = entries.flat_map(|package| PACKAGE_FILES.map(|name| package.join(name)));
    files.filter(|file| file.is_file()).collect()
}

fn is_archive(file: &Path) -> bool {
    file.extension().is_some_and(|extension| extension == "crate")
}

/// Whether Cargo reads a file of the base branch in this package source, or a link there can
/// lead to one.
fn is_read(directory: &str, is_registry: bool, file: &SourceEntry) -> bool {
    let inside = file.path.strip_prefix(directory);
    let inside =
        inside.and_then(|path| path.strip_prefix(if directory.is_empty() { "" } else { "/" }));
    let Some(inside) = inside.filter(|inside| !inside.starts_with('.')) else { return false };
    match inside.split_once('/') {
        None => file.is_link() || is_registry && is_archive(Path::new(inside)),
        Some((index, _)) if is_registry => index == "index",
        Some((_, name)) => PACKAGE_FILES.contains(&name),
    }
}

/// The hashes of files as Git stores them, which can be with other line ends.
fn hashes_of(repo_root: &Path, files: &BTreeSet<String>) -> Result<Vec<String>> {
    let mut git = Command::new("git")
        .args(["hash-object", "--stdin-paths"])
        .current_dir(repo_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .context("failed to run git")?;
    let mut input = git.stdin.take().context("git has no input")?;
    let names = files.iter().flat_map(|file| [file, "\n"]).collect::<String>();
    // Git answers while it reads
    let writer = std::thread::spawn(move || input.write_all(names.as_bytes()));
    let output = git.wait_with_output()?;
    let hashes = String::from_utf8_lossy(&output.stdout);
    let hashes = hashes.lines().map(str::to_owned).collect::<Vec<_>>();
    ensure!(
        writer.join().is_ok_and(|written| written.is_ok())
            && output.status.success()
            && hashes.len() == files.len(),
        "Git could not read the files of a package source"
    );
    Ok(hashes)
}

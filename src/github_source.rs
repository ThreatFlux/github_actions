//! Read-only source identity checks for independently locked release consumers.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::GitHubClient;
use crate::{cargo::is_skipped_directory, remote, versioning::SourceFiles};

#[derive(Deserialize)]
struct SourceTree {
    tree: Vec<SourceEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
pub struct SourceEntry {
    pub(crate) path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    pub(crate) sha: String,
}

impl SourceEntry {
    pub(crate) fn is_link(&self) -> bool {
        self.mode == "120000"
    }
}

/// The files of one tree. To look up a single path, only the directories on that path are
/// read, each of them once, so the size of the repository does not matter for that.
/// [`Self::all`] needs the complete list of the tree.
pub struct TreeFiles<'a> {
    github: &'a GitHubClient,
    repository: String,
    root: String,
    directories: BTreeMap<String, SourceTree>,
}

impl<'a> TreeFiles<'a> {
    pub(crate) fn new(github: &'a GitHubClient, owner: &str, repository: &str, root: &str) -> Self {
        Self {
            github,
            repository: format!("{owner}/{repository}"),
            root: root.to_owned(),
            directories: BTreeMap::new(),
        }
    }

    /// The blob of a file. Links are refused, and executable files if the file `is_updated`,
    /// because an update would turn them into plain files.
    pub(crate) fn regular_file_sha(&mut self, path: &str, is_updated: bool) -> Result<String> {
        let file =
            self.entry(path)?.with_context(|| format!("'{path}' is not on the base branch"))?;
        ensure!(
            file.mode == "100644" || file.mode == "100755" && !is_updated,
            "'{path}' is a link or an executable file on the base branch; update it by hand"
        );
        Ok(file.sha.clone())
    }

    /// The blob of a symbolic link, if there is one.
    pub(crate) fn link_sha(&mut self, path: &str) -> Result<Option<String>> {
        let entry = self.entry(path)?;
        Ok(entry.filter(|entry| entry.is_link()).map(|link| link.sha.clone()))
    }

    /// The first symbolic link above a path. The tree does not say what is behind it.
    pub(crate) fn link_above(&mut self, path: &str) -> Result<Option<String>> {
        for (end, _) in path.match_indices('/') {
            if self.link_sha(&path[..end])?.is_some() {
                return Ok(Some(path[..end].to_owned()));
            }
        }
        Ok(None)
    }

    pub(crate) fn has(&mut self, path: &str) -> Result<bool> {
        self.entry(path).map(|entry| entry.is_some())
    }

    /// Every file and link, by its path from the root. Stop if GitHub cannot list the whole tree
    /// at once: its limits are 100,000 entries, with the directories, and 7 MB.
    pub(crate) fn all(&self) -> Result<Vec<SourceEntry>> {
        let response = self.github.get_with_retry(
            &format!("/repos/{}/git/trees/{}?recursive=1", self.repository, self.root),
            || String::from("list the files on the base branch"),
        )?;
        let tree = response.json::<SourceTree>().context("decode the files on the base branch")?;
        ensure!(
            !tree.truncated,
            "the base branch has too many files for GitHub to list, so it can have a lockfile that this update does not know"
        );
        Ok(tree.tree.into_iter().filter(|entry| entry.kind == "blob").collect())
    }

    fn entry(&mut self, path: &str) -> Result<Option<&SourceEntry>> {
        let mut directory = self.root.clone();
        let (parents, name) = path.rsplit_once('/').unwrap_or(("", path));
        for part in parents.split('/').filter(|part| !part.is_empty()) {
            match self.find(&directory, part, path)? {
                Some(entry) if entry.kind == "tree" => directory = entry.sha.clone(),
                _ => return Ok(None),
            }
        }
        self.find(&directory, name, path)
    }

    fn find(&mut self, directory: &str, name: &str, path: &str) -> Result<Option<&SourceEntry>> {
        if !self.directories.contains_key(directory) {
            let response = self.github.get_with_retry(
                &format!("/repos/{}/git/trees/{directory}", self.repository),
                || format!("read the directory of '{path}'"),
            )?;
            let tree = response.json().context("decode a source directory")?;
            self.directories.insert(directory.to_owned(), tree);
        }
        let tree = &self.directories[directory];
        let entry = tree.tree.iter().find(|entry| entry.path == name);
        ensure!(
            entry.is_some() || !tree.truncated,
            "GitHub does not list all files in the directory of '{path}'"
        );
        Ok(entry)
    }
}

/// Every lockfile with a manifest next to it, except in the directories that an update skips.
pub fn lockfiles(files: &[SourceEntry]) -> Vec<&str> {
    let files = files.iter().map(|entry| entry.path.as_str()).collect::<BTreeSet<_>>();
    let has_manifest = |path: &&str| {
        let directory = path.strip_suffix("Cargo.lock");
        directory
            .filter(|directory| directory.is_empty() || directory.ends_with('/'))
            .filter(|directory| !directory.split('/').any(is_skipped_directory))
            .is_some_and(|directory| files.contains(format!("{directory}Cargo.toml").as_str()))
    };
    files.iter().copied().filter(has_manifest).collect()
}

impl GitHubClient {
    pub(crate) fn regular_files_at_commit(
        &self,
        owner: &str,
        repository: &str,
        commit_sha: &str,
    ) -> Result<BTreeMap<String, String>> {
        self.regular_files(owner, repository, commit_sha, "?recursive=1")
    }

    /// The same for the top folder alone, which stays small in any repository.
    pub(crate) fn regular_root_files_at_commit(
        &self,
        owner: &str,
        repository: &str,
        commit_sha: &str,
    ) -> Result<BTreeMap<String, String>> {
        self.regular_files(owner, repository, commit_sha, "")
    }

    fn regular_files(
        &self,
        owner: &str,
        repository: &str,
        commit_sha: &str,
        query: &str,
    ) -> Result<BTreeMap<String, String>> {
        let response = self.get_with_retry(
            &format!("/repos/{owner}/{repository}/git/trees/{commit_sha}{query}"),
            || format!("read tracked release source at {commit_sha}"),
        )?;
        let source = response.json::<SourceTree>().context("decode tracked release source tree")?;
        ensure!(
            !source.truncated,
            "tracked release source tree is truncated; refusing partial ownership evidence"
        );
        Ok(source
            .tree
            .into_iter()
            .filter(|entry| {
                entry.kind == "blob" && matches!(entry.mode.as_str(), "100644" | "100755")
            })
            .map(|entry| (entry.path, entry.sha))
            .collect())
    }

    pub(crate) fn validate_release_sources(
        &self,
        owner: &str,
        repository: &str,
        repo_root: &Path,
        tracked: &BTreeMap<String, String>,
        originals: &SourceFiles,
    ) -> Result<()> {
        for (file, original) in originals {
            ensure!(
                std::fs::symlink_metadata(file)
                    .is_ok_and(|metadata| metadata.file_type().is_file())
                    && file.canonicalize().is_ok_and(|canonical| &canonical == file),
                "release source '{}' is missing, non-regular or redirected",
                file.display()
            );
            let relative = remote::relative_repository_path(repo_root, file)?;
            let sha = tracked.get(&relative).with_context(|| {
                format!("release source '{relative}' is not a tracked regular file")
            })?;
            let contents = self.release_source_blob(owner, repository, &relative, sha)?;
            ensure!(
                contents.as_ref() == original.as_bytes(),
                "release source '{relative}' differs from the analyzed commit; refusing ambient changes"
            );
        }
        Ok(())
    }

    pub(crate) fn release_source_blob(
        &self,
        owner: &str,
        repository: &str,
        relative: &str,
        sha: &str,
    ) -> Result<impl AsRef<[u8]> + use<>> {
        let description = || format!("read exact tracked release blob for '{relative}'");
        let path = format!("/repos/{owner}/{repository}/git/blobs/{sha}");
        let response = self.send_raw_with_retry(
            || self.get(&path).header("Accept", "application/vnd.github.raw+json"),
            &description,
        )?;
        let response = if response.status().is_success() {
            response
        } else {
            self.error_from_response(response, &description())?
        };
        response.bytes().with_context(description)
    }
}

#[cfg(test)]
#[path = "github_source_tests.rs"]
mod tests;

//! Read-only source identity checks for independently locked release consumers.
use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use super::GitHubClient;
use crate::{remote, versioning::SourceFiles};

#[derive(Deserialize)]
struct SourceTree {
    tree: Vec<SourceEntry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct SourceEntry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    sha: String,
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

    /// The blob of one file below `tree`. Only the directories on its path are
    /// read, so the size of the repository does not matter. Links and executable
    /// files are refused, because an update would turn them into plain files.
    pub(crate) fn regular_file_sha(
        &self,
        owner: &str,
        repository: &str,
        tree: &str,
        path: &str,
    ) -> Result<String> {
        let mut found = None;
        let mut directory = tree.to_owned();
        for part in path.split('/') {
            let response = self.get_with_retry(
                &format!("/repos/{owner}/{repository}/git/trees/{directory}"),
                || format!("read the directory of '{path}'"),
            )?;
            let source = response.json::<SourceTree>().context("decode a source directory")?;
            let entry = source
                .tree
                .into_iter()
                .find(|entry| entry.path == part)
                .with_context(|| format!("'{path}' is not on the base branch"))?;
            directory.clone_from(&entry.sha);
            found = Some(entry);
        }
        let file = found.context("empty path")?;
        ensure!(
            file.kind == "blob" && file.mode == "100644",
            "'{path}' is a link or an executable file on the base branch; update it by hand"
        );
        Ok(file.sha)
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

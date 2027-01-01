//! Compares the files that an update was built from with the base branch.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail, ensure};

use crate::{
    github::{
        GitHubClient,
        source::{SourceEntry, TreeFiles, lockfiles},
    },
    model::FileUpdate,
    package_sources::PackageSources,
    remote::{PullRequestOptions, relative_repository_path},
};

/// What the base branch must have besides [`PullRequestOptions::sources`].
#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct BaseFiles {
    /// Symbolic links, and where they lead.
    pub links: BTreeMap<PathBuf, String>,
    /// Files that it must not have.
    pub absent: BTreeSet<PathBuf>,
    /// The lockfiles that the update covers, relative to the repository. It must not have
    /// others, because they can depend on an updated manifest. Nothing if that does not matter.
    pub lockfiles: Option<BTreeSet<PathBuf>>,
    /// The packages in the checkout that Cargo read for a refreshed lockfile.
    pub packages: PackageSources,
}

impl BaseFiles {
    /// Stop if the base branch is not as the update needs it.
    pub(crate) fn ensure_unchanged(
        &self,
        github: &GitHubClient,
        file_updates: &[FileUpdate],
        options: &PullRequestOptions,
        tree: &str,
    ) -> Result<()> {
        let (owner, repo) = (&options.owner, &options.repo);
        let mut files = TreeFiles::new(github, owner, repo, tree);
        for (file, source) in &options.sources {
            let path = relative_repository_path(&options.repo_root, file)?;
            let is_updated = file_updates.iter().any(|update| update.file == *file);
            let sha = files.regular_file_sha(&path, is_updated)?;
            let on_base = github.release_source_blob(owner, repo, &path, &sha)?;
            ensure!(
                on_base.as_ref() == source.as_bytes(),
                "'{path}' on the base branch differs from the file this update was built from; bring the checkout up to date with it and run again"
            );
        }
        self.ensure_same_links(&mut files, github, options)?;
        self.ensure_absent(&mut files, options)?;
        if let Some(known) = &self.lockfiles {
            let files = files.all()?;
            ensure_known(known, &files)?;
            self.packages.ensure_same(&files)?;
        }
        Ok(())
    }

    fn ensure_same_links(
        &self,
        files: &mut TreeFiles<'_>,
        github: &GitHubClient,
        options: &PullRequestOptions,
    ) -> Result<()> {
        for (link, target) in &self.links {
            let path = relative_repository_path(&options.repo_root, link)?;
            let on_base = files
                .link_sha(&path)?
                .map(|sha| github.release_source_blob(&options.owner, &options.repo, &path, &sha))
                .transpose()?;
            ensure!(
                on_base.is_some_and(|on_base| on_base.as_ref() == target.as_bytes()),
                "'{path}' is not the same link on the base branch as in the checkout; bring the checkout up to date with it and run again"
            );
        }
        Ok(())
    }

    fn ensure_absent(&self, files: &mut TreeFiles<'_>, options: &PullRequestOptions) -> Result<()> {
        for file in &self.absent {
            let path = relative_repository_path(&options.repo_root, file)?;
            if let Some(link) = files.link_above(&path)? {
                bail!(
                    "'{link}' is a link on the base branch and not in the checkout, and can lead to another '{path}'; bring the checkout up to date with it and run again"
                );
            }
            ensure!(
                !files.has(&path)?,
                "'{path}' is on the base branch, and Git does not track it in the checkout; bring the checkout up to date with it and run again"
            );
        }
        Ok(())
    }
}

/// Stop if the base branch has a lockfile that is not one of these.
fn ensure_known(known: &BTreeSet<PathBuf>, files: &[SourceEntry]) -> Result<()> {
    for path in lockfiles(files) {
        ensure!(
            known.contains(Path::new(path)),
            "'{path}' is on the base branch, and Git does not track it with its manifest in the checkout; bring the checkout up to date with it and run again"
        );
    }
    Ok(())
}

//! Compares the files that an update was built from with the base branch.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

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
    /// Symbolic links, and the bytes of the path that they lead to.
    pub links: BTreeMap<PathBuf, Vec<u8>>,
    /// Files that it must not have.
    pub absent: BTreeSet<PathBuf>,
    /// The lockfiles that the update covers, relative to the repository. It must not have
    /// others, because they can depend on an updated manifest. Nothing if that does not matter.
    /// Otherwise GitHub has to list the whole base branch, also if this is empty, and it does
    /// that for up to 100,000 files and directories, and 7 MB.
    pub lockfiles: Option<BTreeSet<PathBuf>>,
    /// The packages in the checkout that Cargo read for a refreshed lockfile.
    pub packages: PackageSources,
    /// Whether the files of the update can get other line ends, which Git can change in a
    /// checkout. Not if something names their exact contents, such as a digest.
    pub converts_line_ends: bool,
}

impl BaseFiles {
    /// Stop if the base branch is not as the update needs it. Returns the updates, with the line
    /// ends that their files have there if those can change.
    pub(crate) fn ensure_unchanged(
        &self,
        github: &GitHubClient,
        file_updates: &[FileUpdate],
        options: &PullRequestOptions,
        tree: &str,
    ) -> Result<Vec<FileUpdate>> {
        let (owner, repo) = (&options.owner, &options.repo);
        let mut files = TreeFiles::new(github, owner, repo, tree);
        let mut file_updates = file_updates.to_vec();
        for (file, source) in &options.sources {
            let path = relative_repository_path(&options.repo_root, file)?;
            let updates = file_updates.iter_mut().filter(|update| update.file == *file);
            let mut updates = updates.peekable();
            let sha = files.regular_file_sha(&path, updates.peek().is_some())?;
            let on_base = github.release_source_blob(owner, repo, &path, &sha)?;
            // No text of a checkout is the same as one with other bytes than UTF-8
            let on_base = std::str::from_utf8(on_base.as_ref()).ok();
            let is_same =
                |on_base: &&str| with_short_line_ends(on_base) == with_short_line_ends(source);
            let on_base = on_base.filter(is_same).with_context(|| format!(
                "'{path}' on the base branch differs from the file this update was built from; bring the checkout up to date with it and run again"
            ))?;
            if !self.converts_line_ends {
                ensure!(
                    on_base == source,
                    "'{path}' has other line ends on the base branch than in the checkout, and the update has to be published as it is; check it out without the conversion, for example with `git config core.autocrlf false` or without `eol=crlf` in .gitattributes, and run again"
                );
                continue;
            }
            for update in updates {
                update.updated_content = with_line_ends_of(on_base, &update.updated_content);
            }
        }
        self.ensure_same_links(&mut files, github, options)?;
        self.ensure_absent(&mut files, options)?;
        if let Some(known) = &self.lockfiles {
            let files = files.all()?;
            ensure_known(known, &files)?;
            self.packages.ensure_same(&files)?;
        }
        Ok(file_updates)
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
                on_base.is_some_and(|on_base| on_base.as_ref() == target.as_slice()),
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

fn with_short_line_ends(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// A new text for a file with the line ends of the old one, unless that has both kinds.
fn with_line_ends_of(old: &str, new: &str) -> String {
    let (long, all) = (old.matches("\r\n").count(), old.matches('\n').count());
    match long {
        0 => with_short_line_ends(new),
        long if long == all => with_short_line_ends(new).replace('\n', "\r\n"),
        _ => new.to_owned(),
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

//! Tagging a version and publishing its GitHub Release exactly once.
//!
//! Two runs can publish the same merged version at the same time, and the
//! answer to a write can get lost. GitHub allows one published release for a
//! tag, so the release decides which run published the version.

use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hasher},
};

use anyhow::{Result, ensure};

use super::{PreparedRelease, ReleaseAction, ReleaseOptions, ReleasePublisher, TagStyle};
use crate::github::ReleaseInfo;

const RUN_MARKER_PREFIX: &str = "<!-- automated-release-run: ";

/// Which run created the version tag.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
enum TagCreator {
    ThisRun,
    /// The tag is exactly what this run asked for, but the request was refused.
    /// Either only the answer to an earlier attempt was lost, or another run
    /// for the same commit was first.
    Unclear,
    AnotherRun,
}

impl ReleasePublisher {
    /// Tag `commit_sha` and publish the release of that tag. `None` means that
    /// another run publishes, or has published, the same version.
    pub(super) fn tag_and_publish(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        commit_sha: &str,
        notes: &str,
    ) -> Result<Option<ReleaseInfo>> {
        let creator = self.create_version_tag(options, prepared, commit_sha)?;
        if creator == TagCreator::AnotherRun {
            return Ok(None);
        }
        // Only a run that may not own the tag signs its release. So the run
        // that created the tag knows an unsigned release as its own, and every
        // run knows a release that another one signed.
        let marker = (creator == TagCreator::Unclear).then(run_marker);
        let body = marker
            .as_ref()
            .map_or_else(|| notes.to_owned(), |marker| format!("{notes}\n\n{marker}"));
        if self.draft_release {
            ensure!(
                marker.is_none(),
                "tag {} is on this commit, but the answer to its creation was lost or another run created it. GitHub allows several drafts for one tag, so this run creates none. Check that no other release run is active for this version, then create the draft release manually",
                prepared.tag
            );
            return self.create_release_object(options, prepared, commit_sha, &body).map(Some);
        }
        let error = match self.create_release_object(options, prepared, commit_sha, &body) {
            Ok(release) => return Ok(Some(release)),
            Err(error) => error,
        };
        // The release can be there all the same: from an attempt of this run
        // whose answer was lost, or from another run.
        let published = self.github.published_release(&options.owner, &options.repo, &prepared.tag);
        let Ok(Some((release, published_body))) = published else {
            return Err(error);
        };
        let is_own = marker.map_or_else(
            || !published_body.contains(RUN_MARKER_PREFIX),
            |marker| published_body.contains(&marker),
        );
        Ok(is_own.then_some(release))
    }

    fn create_release_object(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        commit_sha: &str,
        body: &str,
    ) -> Result<ReleaseInfo> {
        let (owner, repo, tag) = (&options.owner, &options.repo, &prepared.tag);
        let name = format!("Release {tag}");
        if self.draft_release {
            self.github.create_draft_release(owner, repo, tag, &name, body, commit_sha)
        } else if matches!(prepared.action, ReleaseAction::TagManifestVersion { .. }) {
            // The branch can move on, and a newer release come out, until this
            // request arrives. That one has to stay the latest.
            self.github.create_release_in_version_order(owner, repo, tag, &name, body, commit_sha)
        } else {
            self.github.create_release(owner, repo, tag, &name, body, commit_sha)
        }
    }

    /// Create the version tag, or find out who did when GitHub refuses it.
    ///
    /// Two commits on the branch can hold the same untagged version, and their
    /// runs can overlap after both found no tag. A run only gives way to a tag
    /// that is there now and on the same line of history. Any other failure
    /// stays an error.
    fn create_version_tag(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        commit_sha: &str,
    ) -> Result<TagCreator> {
        let (owner, repo) = (&options.owner, &options.repo);
        let tag_target = match options.tag_style {
            TagStyle::Annotated => self.github.create_annotated_tag(
                owner,
                repo,
                &prepared.tag,
                &format!("Release {}", prepared.tag),
                commit_sha,
            )?,
            TagStyle::Lightweight => commit_sha.to_owned(),
        };
        let tag_ref = format!("tags/{}", prepared.tag);
        let Err(error) = self.github.create_ref(owner, repo, &tag_ref, &tag_target) else {
            return Ok(TagCreator::ThisRun);
        };
        let Ok(Some(existing)) = self.github.reference_sha(owner, repo, &tag_ref) else {
            return Err(error);
        };
        let only_tags = prepared.file_updates.is_empty()
            && matches!(prepared.action, ReleaseAction::TagManifestVersion { .. });
        if existing == tag_target {
            // No other run can tag a commit that this run just made. For a
            // commit from the branch, two runs can even get the same annotated
            // tag object, when they create it in the same second.
            return Ok(if only_tags { TagCreator::Unclear } else { TagCreator::ThisRun });
        }
        let full_ref = format!("refs/{tag_ref}");
        let on_same_line = |ancestor: &str, descendant: &str| {
            self.github.is_ancestor(owner, repo, ancestor, descendant).unwrap_or(false)
        };
        // A run that committed something first cannot leave that untagged.
        if only_tags && (on_same_line(commit_sha, &full_ref) || on_same_line(&full_ref, commit_sha))
        {
            return Ok(TagCreator::AnotherRun);
        }
        Err(error)
    }
}

/// A line that names this run in the release it publishes. GitHub does not
/// show it on the release page.
fn run_marker() -> String {
    let random = || RandomState::new().build_hasher().finish();
    format!("{RUN_MARKER_PREFIX}{:016x}{:016x} -->", random(), random())
}

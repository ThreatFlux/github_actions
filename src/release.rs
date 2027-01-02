//! Automated release publishing driven by conventional commits.
//!
//! The publisher analyzes commits since the last release tag through the
//! GitHub REST API, bumps the Cargo manifest version, and creates the release
//! commit, tag, and GitHub Release without shelling out to git â€” so it runs in
//! minimal containers. Failures after object creation but before the branch
//! ref update leave only unreachable git objects behind, which GitHub
//! garbage-collects; the window between tag creation and release creation is
//! not auto-healed and requires a manual `gh release create` for the tag.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use regex::Regex;
use semver::Version;

use crate::{
    changelog,
    conventional::{self, BumpLevel, ConventionalCommit},
    github::{GitHubClient, TreeEntry},
    model::FileUpdate,
    remote, versioning,
};

#[path = "release_publication.rs"]
mod publication;

const MAX_COMPARE_PAGES: u32 = 10;

/// How many later states of the branch a run reads before it tags a validated
/// commit that the branch has moved past.
const MAX_LATER_HEADS: usize = 100;

/// How often a run reads them again because the branch moved in the meantime.
const MAX_HISTORY_SCANS: usize = 3;
const MAX_FIRST_RELEASE_PAGES: u32 = 3;
const AUTOMATED_RELEASE_BRANCH_PREFIX: &str = "automation/release";

/// How the release tag is created. Annotated tags are the default: they
/// carry a tagger identity and satisfy `git cat-file -t == "tag"` provenance
/// checks. The moving major alias tag is always lightweight.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Default)]
pub enum TagStyle {
    #[default]
    Annotated,
    Lightweight,
}

/// Which part of the release a run performs.
///
/// A container action cannot pin a runtime image built from its own release,
/// because an image tagged with the version only exists once the tag does.
/// Splitting the release breaks that cycle: [`Self::Bump`] lands the version
/// bump so an image can be built from the released version, and [`Self::Tag`]
/// then pins that image and tags the result. Only the two Dockerfiles differ
/// between the image's source and the tagged tree, and they do not affect the
/// image, so the tag ships a runtime whose reported version is its own.
#[derive(Debug, Clone, Copy, Eq, PartialEq, Default)]
pub enum ReleasePhase {
    /// Bump, tag, and publish in a single run.
    #[default]
    All,
    /// Commit the version bump and stop, leaving the version untagged.
    Bump,
    /// Tag and publish the version the manifest already holds, without bumping.
    Tag,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ReleaseOptions {
    pub repo_root: PathBuf,
    pub owner: String,
    pub repo: String,
    pub base_branch: Option<String>,
    /// Forced bump level; `None` derives it from conventional commits.
    pub bump: Option<BumpLevel>,
    pub tag_prefix: String,
    pub tag_style: TagStyle,
    pub update_major_alias: bool,
    /// Commit message template; `{version}` is replaced with the new version.
    pub commit_message: String,
    /// Create or refresh an automation-owned release branch and pull request
    /// instead of publishing directly to the base branch.
    pub create_pr: bool,
    pub release_branch: String,
    pub dry_run: bool,
    /// Extra working-tree files to stage into the release commit, on top of
    /// the manifest and lockfile rewrites. Paths already covered by the
    /// version rewrite are ignored so the rewrite stays authoritative.
    pub extra_files: Vec<PathBuf>,
    /// Changelog that gets a dated section for the new version in the commit
    /// that bumps it. A version the manifest already holds leaves it alone.
    pub changelog_file: Option<PathBuf>,
    pub phase: ReleasePhase,
}

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum ReleaseOutcome {
    Released,
    /// The version bump was committed; the tag and release are still pending.
    VersionCommitted,
    PullRequestCreated,
    PullRequestUpdated,
    DryRun,
    SkippedNoReleasableChanges,
    SkippedRace,
    SkippedTagExists,
    /// The base branch moved past the validated commit, and nothing is tagged
    /// there. The run for the current head decides instead.
    SkippedAdvancedBase(AdvancedBaseSkip),
}

/// Why a run tags nothing on a validated commit the base branch moved past.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum AdvancedBaseSkip {
    /// The version there is not above the latest release tag.
    NothingPending,
    /// The version there is too low for the commits since the last release.
    VersionTooLow,
    /// The branch went to a lower version after that commit, which withdrew the
    /// release. A later commit can hold the same version again, with changes
    /// that a tag on the older commit would miss.
    Withdrawn,
    /// The run could not confirm that the release was not withdrawn: a later
    /// state of the branch could not be read, there were too many, its history
    /// does not lead back to the commit, or it kept moving.
    HistoryUnclear,
}

/// What a run does once its analysis finds a version to release, or on a dry
/// run what it would have done. Recorded so a dry run can say which path the
/// real run takes, not just which version it computed.
#[derive(Debug, Clone, Eq, PartialEq)]
pub enum ReleaseAction {
    /// Commit the version bump to `branch`, tag that commit, and publish the
    /// GitHub Release.
    CommitAndRelease { branch: String },
    /// Commit the version bump to `branch` and stop, leaving the tag to a later
    /// [`ReleasePhase::Tag`] run.
    CommitBump { branch: String },
    /// Tag the version the manifest already holds on `branch` and publish its
    /// GitHub Release, without bumping it. Only staged extra files, if any, are
    /// committed first.
    TagManifestVersion { branch: String },
    /// Point `release_branch` at a prepared release commit on top of `base` and
    /// open or update its pull request into `base`. Nothing is tagged until the
    /// pull request merges.
    ProposeReleasePullRequest { release_branch: String, base: String },
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ReleaseReport {
    pub outcome: ReleaseOutcome,
    /// The path the run took (or, on a dry run, would take); `None` when it
    /// stopped before choosing one because nothing needed releasing or the tag
    /// already exists.
    pub action: Option<ReleaseAction>,
    pub current_version: String,
    pub next_version: Option<String>,
    pub bump: Option<BumpLevel>,
    pub tag: Option<String>,
    /// The major alias tag this run moved.
    pub major_alias: Option<String>,
    /// Why the major alias tag does not hold this release or a later one,
    /// when the run could not move it.
    pub major_alias_warning: Option<String>,
    pub commit_sha: Option<String>,
    pub release_url: Option<String>,
    pub pull_request_number: Option<u64>,
    pub pull_request_url: Option<String>,
    pub release_branch: Option<String>,
    pub notes: Option<String>,
    pub commits_analyzed: usize,
    pub commit_range_truncated: bool,
    pub files_updated: Vec<PathBuf>,
}

impl ReleaseReport {
    /// Render `$GITHUB_OUTPUT` lines. Keys are always present; values are
    /// empty when the outcome did not produce them.
    pub fn github_outputs(&self, notes_file: &Path) -> String {
        let notes_path =
            if self.notes.is_some() { notes_file.display().to_string() } else { String::new() };
        format!(
            "released={}\nversion={}\ntag={}\ncommit={}\nrelease-url={}\nrelease-pr-number={}\nrelease-pr-url={}\nrelease-branch={}\nnotes-file={notes_path}\n",
            self.outcome == ReleaseOutcome::Released,
            self.next_version.as_deref().unwrap_or_default(),
            self.tag.as_deref().unwrap_or_default(),
            self.commit_sha.as_deref().unwrap_or_default(),
            self.release_url.as_deref().unwrap_or_default(),
            self.pull_request_number.map(|number| number.to_string()).unwrap_or_default(),
            self.pull_request_url.as_deref().unwrap_or_default(),
            self.release_branch.as_deref().unwrap_or_default(),
        )
    }
}

#[derive(Debug)]
struct Analysis {
    branch: String,
    head_sha: String,
    /// The base branch has already moved past `head_sha`.
    base_advanced: bool,
    preview_sources: Option<BTreeMap<String, String>>,
    current_version: String,
    current: Version,
    /// Name of the latest release tag and the version it carries, both absent
    /// until the first release.
    last_tag: Option<String>,
    last_released: Option<Version>,
    commits: Vec<ConventionalCommit>,
    truncated: bool,
}

impl Analysis {
    /// True when the manifest holds a version that was never tagged.
    ///
    /// A direct release tags the version in the same run that bumps it, so the
    /// two only diverge once a release pull request lands its bump on the base
    /// branch without a tag - or on a repository that has never released.
    fn manifest_unreleased(&self) -> bool {
        self.last_released.as_ref().is_none_or(|released| self.current > *released)
    }

    fn inferred_bump(&self, pre_v1_breaking_minor: bool) -> Option<BumpLevel> {
        let baseline = self.last_released.as_ref().unwrap_or(&self.current);
        conventional::required_bump(&self.commits).map(|bump| {
            if pre_v1_breaking_minor && baseline.major == 0 && bump == BumpLevel::Major {
                BumpLevel::Minor
            } else {
                bump
            }
        })
    }

    /// Recheck the merged bump against the entire release range before tagging.
    fn release_pr_correction(&self, pre_v1_breaking_minor: bool) -> Result<Option<BumpLevel>> {
        let (Some(tag), Some(previous)) = (&self.last_tag, &self.last_released) else {
            return Ok(None);
        };
        anyhow::ensure!(
            !self.truncated,
            "cannot tag version {} with an incomplete commit range since {tag}",
            self.current
        );
        Ok(self
            .inferred_bump(pre_v1_breaking_minor)
            .filter(|&bump| self.current < conventional::bump_version(previous, bump)))
    }

    /// Refuse to release from a manifest older than the latest release tag.
    ///
    /// The commit range starts at the highest tag, but the next version is
    /// bumped from the manifest. A manifest behind that tag therefore yields a
    /// version at or below one already released: it either collides with an
    /// existing tag or publishes a release older than the latest one, and as
    /// the range never moves past the highest tag, every later run repeats it.
    fn ensure_manifest_not_behind_latest_tag(&self) -> Result<()> {
        match (&self.last_tag, &self.last_released) {
            (Some(tag), Some(released)) if self.current < *released => bail!(
                "Cargo.toml version {current} is lower than the latest release tag {tag}. \
                 Releasing would bump from {current} and produce a version at or below one that is \
                 already tagged. Set the manifest version to {released}, or delete {tag} if it was \
                 created by mistake, then re-run.",
                current = self.current_version,
            ),
            _ => Ok(()),
        }
    }
}

/// What the changelog section of a release is made from.
struct ChangelogSection<'a> {
    version: &'a str,
    /// The release notes, for a changelog without entries.
    notes: &'a str,
    /// The commit that is released.
    base: &'a str,
    /// The head of an earlier proposal for this release.
    proposal: Option<&'a str>,
    last_tag: Option<&'a str>,
}

/// The refs a release pull request is built from.
#[derive(Clone, Copy)]
struct ProposalRefs<'a> {
    /// The automation-owned release branch.
    head: &'a str,
    /// The branch the release merges into.
    base: &'a str,
    /// The base commit this run analyzed.
    base_sha: &'a str,
    /// The proposal commit this run wrote to `head`.
    commit_sha: &'a str,
}

#[derive(Debug)]
struct PreparedRelease {
    branch: String,
    head_sha: String,
    next_version: Version,
    tag: String,
    file_updates: Vec<FileUpdate>,
    action: ReleaseAction,
    release_branch_head: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ReleasePublisher {
    github: GitHubClient,
    draft_release: bool,
    pre_v1_breaking_minor: bool,
    minimum_bump: Option<BumpLevel>,
    allow_advanced_base: bool,
}

impl ReleasePublisher {
    #[must_use]
    pub const fn new(github: GitHubClient) -> Self {
        Self {
            github,
            draft_release: false,
            pre_v1_breaking_minor: false,
            minimum_bump: None,
            allow_advanced_base: false,
        }
    }

    /// Create a draft release object so a native publisher can attach and
    /// verify its complete asset inventory before explicitly publishing it.
    /// This changes no tag, source, phase, or pull-request guard.
    #[must_use]
    pub const fn with_draft_release(mut self, draft_release: bool) -> Self {
        self.draft_release = draft_release;
        self
    }

    /// Infer a minor release for breaking changes to a 0.x package.
    #[must_use]
    pub const fn with_pre_v1_breaking_minor(mut self, enabled: bool) -> Self {
        self.pre_v1_breaking_minor = enabled;
        self
    }

    /// Release at least this bump when it is inferred, even when no commit
    /// asks for one. An explicit bump and a pending manifest version ignore it,
    /// and a higher version in the open release pull request still wins.
    #[must_use]
    pub const fn with_minimum_bump(mut self, minimum: Option<BumpLevel>) -> Self {
        self.minimum_bump = minimum;
        self
    }

    /// Let [`Self::release_at_head`] tag a merged release after the base branch
    /// has moved past the validated commit.
    ///
    /// Validating the commit that merges a release pull request can take longer
    /// than the next merge. Without this the version stays untagged, and is
    /// lost once a later proposal replaces it. Only a run in `create_pr` mode
    /// with [`ReleasePhase::All`] and no extra files uses it. On a commit that
    /// is no longer the head such a run only tags the version its manifest
    /// already holds: it never commits, bumps, or proposes anything there, and
    /// it refuses a commit that is not part of the base branch's history. It
    /// tags nothing when the branch went to a lower version after that commit.
    #[must_use]
    pub const fn with_advanced_base(mut self, allowed: bool) -> Self {
        self.allow_advanced_base = allowed;
        self
    }

    /// Analyze the commits since the latest release tag and release, propose,
    /// or (on a dry run) report the next version according to `options`.
    ///
    /// Fails when [`Self::with_advanced_base`] is set: nobody named the commit
    /// that passed validation, so a branch that moves on must end the run.
    pub fn release(&self, options: &ReleaseOptions) -> Result<ReleaseReport> {
        self.refuse_advanced_base()?;
        self.release_with_expected_head(options, None, None)
    }

    fn refuse_advanced_base(&self) -> Result<()> {
        anyhow::ensure!(
            !self.allow_advanced_base,
            "an advanced base requires the expected head that was validated"
        );
        Ok(())
    }

    /// Release only if the branch still points at the exact commit validated
    /// by the caller. Reject a mismatch before reading release history or
    /// preparing any writes; the existing mid-run race checks still apply.
    pub fn release_at_head(
        &self,
        options: &ReleaseOptions,
        expected_head: &str,
    ) -> Result<ReleaseReport> {
        anyhow::ensure!(
            !expected_head.trim().is_empty(),
            "expected release head must not be empty"
        );
        self.release_with_expected_head(options, Some(expected_head), None)
    }

    /// Preview an immutable candidate commit instead of the current base head.
    /// Every manifest and lockfile consulted must match that commit. This API
    /// cannot publish or relax the validated-head guard used by real releases,
    /// so like [`Self::release`] it fails with [`Self::with_advanced_base`] set.
    pub fn preview_at_commit(
        &self,
        options: &ReleaseOptions,
        analysis_sha: &str,
    ) -> Result<ReleaseReport> {
        anyhow::ensure!(options.dry_run, "analysis SHA is only supported for dry-run previews");
        self.refuse_advanced_base()?;
        anyhow::ensure!(
            analysis_sha.len() == 40 && analysis_sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "analysis SHA must be a full immutable 40-character commit SHA"
        );
        self.release_with_expected_head(options, None, Some(analysis_sha))
    }

    fn release_with_expected_head(
        &self,
        options: &ReleaseOptions,
        expected_head: Option<&str>,
        analysis_sha: Option<&str>,
    ) -> Result<ReleaseReport> {
        self.github.ensure_token()?;
        if options.create_pr {
            validate_release_branch(&options.release_branch)?;
        }
        let analysis = self.analyze(options, expected_head, analysis_sha)?;
        let report = if analysis.base_advanced {
            self.release_behind_head(options, analysis)?
        } else {
            self.release_current_head(options, analysis)?
        };
        anyhow::ensure!(
            expected_head.is_none() || report.outcome != ReleaseOutcome::SkippedRace,
            "release branch advanced after validating {}; the requested release was not performed",
            expected_head.unwrap_or_default()
        );
        Ok(report)
    }

    /// Tag, bump or propose from the head of the base branch.
    fn release_current_head(
        &self,
        options: &ReleaseOptions,
        analysis: Analysis,
    ) -> Result<ReleaseReport> {
        analysis.ensure_manifest_not_behind_latest_tag()?;
        let tag_merged_release_pr = options.create_pr && analysis.manifest_unreleased();
        let correction = if tag_merged_release_pr {
            analysis.release_pr_correction(self.pre_v1_breaking_minor)?
        } else {
            None
        };
        if tag_merged_release_pr && options.phase == ReleasePhase::Bump {
            anyhow::ensure!(
                correction.is_some(),
                "the manifest already holds an untagged version; complete it before proposing another bump"
            );
        }
        if options.phase == ReleasePhase::Tag {
            anyhow::ensure!(
                correction.is_none(),
                "the pending release version is below its release range; request phase bump to propose the correction"
            );
        }
        if options.phase == ReleasePhase::Tag
            || (options.phase == ReleasePhase::All && tag_merged_release_pr && correction.is_none())
        {
            self.release_manifest_version(options, analysis)
        } else {
            self.release_bumped_version(options, analysis, correction)
        }
    }

    /// Tag the merged version a validated commit holds although the base branch
    /// has moved on. Everything else belongs to the run for the current head,
    /// including the correction of a version that is too low for its range.
    fn release_behind_head(
        &self,
        options: &ReleaseOptions,
        analysis: Analysis,
    ) -> Result<ReleaseReport> {
        let skip = if !analysis.manifest_unreleased() {
            Some(AdvancedBaseSkip::NothingPending)
        } else if analysis.release_pr_correction(self.pre_v1_breaking_minor)?.is_some() {
            Some(AdvancedBaseSkip::VersionTooLow)
        } else if options.dry_run {
            // A real run checks this right before it writes the tag.
            let head =
                self.github.branch_head_sha(&options.owner, &options.repo, &analysis.branch)?;
            self.superseded_at_tip(
                options,
                &analysis.branch,
                &analysis.head_sha,
                &analysis.current,
                head,
            )?
        } else {
            None
        };
        let Some(skip) = skip else {
            return self.release_manifest_version(options, analysis);
        };
        let mut report = initial_report(&analysis, None);
        report.outcome = ReleaseOutcome::SkippedAdvancedBase(skip);
        Ok(report)
    }

    /// [`Self::superseded`] for the branch as it is once the check is done.
    /// Reading the history takes many requests, and a revert can land during
    /// them, so the result only counts when the branch is still at `head`.
    fn superseded_at_tip(
        &self,
        options: &ReleaseOptions,
        branch: &str,
        validated: &str,
        version: &Version,
        mut head: String,
    ) -> Result<Option<AdvancedBaseSkip>> {
        for _ in 0..MAX_HISTORY_SCANS {
            let skip = self.superseded(options, validated, version, &head)?;
            if skip.is_some() {
                return Ok(skip);
            }
            let tip = self.github.branch_head_sha(&options.owner, &options.repo, branch)?;
            if tip == head {
                return Ok(None);
            }
            head = tip;
        }
        Ok(Some(AdvancedBaseSkip::HistoryUnclear))
    }

    /// Why the release of `version` at `validated` no longer stands at `head`,
    /// a later state of the branch, or `None` when it does.
    ///
    /// Comparing with the version at `head` alone would miss a release that was
    /// reverted and then merged again with a fix, so every state in between
    /// counts. Commits a merge brought in do not: a pull request opened before
    /// the release holds the older version without withdrawing anything.
    fn superseded(
        &self,
        options: &ReleaseOptions,
        validated: &str,
        version: &Version,
        head: &str,
    ) -> Result<Option<AdvancedBaseSkip>> {
        let (owner, repo) = (&options.owner, &options.repo);
        let history =
            self.github.compare_commit_history(owner, repo, validated, head, MAX_COMPARE_PAGES)?;
        let later = match history.first_parent_path(validated, head) {
            Some(later) if later.len() <= MAX_LATER_HEADS => later,
            _ => return Ok(Some(AdvancedBaseSkip::HistoryUnclear)),
        };
        let mut unclear = false;
        let mut read = BTreeSet::new();
        for sha in later {
            let mut files = self.github.regular_root_files_at_commit(owner, repo, sha)?;
            let Some(blob) = files.remove("Cargo.toml") else {
                unclear = true;
                continue;
            };
            if read.contains(&blob) {
                continue;
            }
            let raw = self.github.release_source_blob(owner, repo, "Cargo.toml", &blob)?;
            match version_in_manifest(raw.as_ref()) {
                Ok(later) if later < *version => return Ok(Some(AdvancedBaseSkip::Withdrawn)),
                Ok(_) => {}
                Err(_) => unclear = true,
            }
            read.insert(blob);
        }
        Ok(unclear.then_some(AdvancedBaseSkip::HistoryUnclear))
    }

    /// Whether this run may finish on a commit the base branch has moved past.
    fn tags_behind_head(&self, options: &ReleaseOptions) -> bool {
        self.allow_advanced_base
            && options.create_pr
            && options.phase == ReleasePhase::All
            && options.extra_files.is_empty()
    }

    /// Bump the manifest version from the conventional commits, then commit it.
    /// [`ReleasePhase::Bump`] stops there; otherwise the same run tags it.
    fn release_bumped_version(
        &self,
        options: &ReleaseOptions,
        analysis: Analysis,
        correction: Option<BumpLevel>,
    ) -> Result<ReleaseReport> {
        let bump = options
            .bump
            .or_else(|| analysis.inferred_bump(self.pre_v1_breaking_minor).max(self.minimum_bump));
        let bump = bump.max(correction);
        let mut report = initial_report(&analysis, bump);

        let Some(bump_level) = bump else {
            return Ok(report);
        };

        let baseline = if correction.is_some() {
            analysis.last_released.as_ref().context("release correction requires a previous tag")?
        } else {
            &analysis.current
        };
        let release_branch_head = if options.create_pr {
            self.github.reference_sha(
                &options.owner,
                &options.repo,
                &format!("heads/{}", options.release_branch),
            )?
        } else {
            None
        };
        let mut next_version = conventional::bump_version(baseline, bump_level);
        if options.bump.is_none()
            && let Some(head) = release_branch_head.as_deref()
            && let Some(pending) = self.pending_release_version(options, &analysis.branch, head)?
        {
            next_version = next_version.max(pending);
        }
        let next = next_version.to_string();
        let tag = format!("{}{next}", options.tag_prefix);
        report.notes = Some(release_notes(options, &tag, &analysis));
        report.next_version = Some(next);
        report.tag = Some(tag.clone());

        if self.tag_exists(options, &tag)? {
            report.outcome = ReleaseOutcome::SkippedTagExists;
            return Ok(report);
        }

        let plan = self.version_rewrite_plan(options, &analysis, &next_version.to_string())?;
        let mut file_updates = plan.file_updates;
        let extra = extra_file_updates(&options.repo_root, &options.extra_files, &file_updates)?;
        file_updates.extend(extra);
        if let Some(changelog) = &options.changelog_file {
            let next = next_version.to_string();
            let notes = report.notes.as_deref().unwrap_or_default();
            let base = &analysis.head_sha;
            let proposal = release_branch_head.as_deref();
            let last_tag = analysis.last_tag.as_deref();
            let section = ChangelogSection { version: &next, notes, base, proposal, last_tag };
            // A version that was merged and never tagged does not stand.
            let last = analysis.last_released.as_ref().zip(last_tag);
            let untagged =
                last.filter(|_| analysis.manifest_unreleased()).map(|(released, tag)| {
                    changelog::Untagged { released, tag, merged: &analysis.current }
                });
            let update = self.changelog_update(options, changelog, &section, untagged.as_ref())?;
            // Both paths are canonical, so another spelling of the path counts too.
            let cargo_file =
                ["Cargo.toml", "Cargo.lock"].iter().any(|name| update.file.ends_with(name));
            if cargo_file || file_updates.iter().any(|planned| planned.file == update.file) {
                bail!(
                    "'{}' is not a changelog: the release writes that file itself",
                    changelog.display()
                );
            }
            file_updates.push(update);
        }

        let action = if options.create_pr {
            ReleaseAction::ProposeReleasePullRequest {
                release_branch: options.release_branch.clone(),
                base: analysis.branch.clone(),
            }
        } else if options.phase == ReleasePhase::Bump {
            ReleaseAction::CommitBump { branch: analysis.branch.clone() }
        } else {
            ReleaseAction::CommitAndRelease { branch: analysis.branch.clone() }
        };
        self.prepare_and_publish(
            options,
            &PreparedRelease {
                branch: analysis.branch,
                head_sha: analysis.head_sha,
                next_version,
                tag,
                file_updates,
                action,
                release_branch_head,
            },
            report,
        )
    }

    /// The changelog with its section for the version, listing the notes when
    /// nothing is under `Unreleased`. The entries of `untagged` versions go to
    /// this version.
    ///
    /// The text comes from `base`, the commit that is released, because it
    /// replaces the whole file there. A checkout of an older commit, or one with
    /// local changes, would undo what others wrote. The checkout only says which
    /// file it is.
    ///
    /// A proposal that already stands on `base` keeps its date. Without that
    /// its contents would change every day, and each change needs new checks
    /// and a new review.
    fn changelog_update(
        &self,
        options: &ReleaseOptions,
        changelog: &Path,
        section: &ChangelogSection,
        untagged: Option<&changelog::Untagged>,
    ) -> Result<FileUpdate> {
        let &ChangelogSection { version, notes, base, proposal, last_tag } = section;
        let mut updates = extra_file_updates(&options.repo_root, &[changelog.to_path_buf()], &[])?;
        let mut update = updates.pop().context("the changelog was not read")?;
        let proposed = match proposal {
            Some(proposal) => self.proposed_date(options, &update.file, version, base, proposal)?,
            None => None,
        };
        let date = proposed.unwrap_or_else(changelog::today);
        let source = self.file_at_commit(options, &update.file, base)?.with_context(|| {
            format!("'{}' is not a regular file at {base}", changelog.display())
        })?;
        // The notes open with a heading that names the release.
        let notes = notes.split_once('\n').map_or("", |(_, entries)| entries);
        let tag_prefix = &options.tag_prefix;
        let release = changelog::Release { version, date: &date, notes, tag_prefix, last_tag };
        update.updated_content = untagged.map_or_else(
            || changelog::date_release(&source, &release),
            |untagged| changelog::date_corrected_release(&source, untagged, &release),
        );
        Ok(update)
    }

    fn proposed_date(
        &self,
        options: &ReleaseOptions,
        changelog: &Path,
        version: &str,
        base: &str,
        proposal: &str,
    ) -> Result<Option<String>> {
        let (owner, repo) = (&options.owner, &options.repo);
        let parent = self.github.commit_facts(owner, repo, proposal)?.first_parent;
        if parent.as_deref() != Some(base) {
            return Ok(None);
        }
        let source = self.file_at_commit(options, changelog, proposal)?;
        Ok(source.and_then(|source| changelog::release_date(&source, version, &options.tag_prefix)))
    }

    /// The text of a file of the checkout as it is at `commit`.
    fn file_at_commit(
        &self,
        options: &ReleaseOptions,
        file: &Path,
        commit: &str,
    ) -> Result<Option<String>> {
        let (owner, repo) = (&options.owner, &options.repo);
        let root = options.repo_root.canonicalize()?;
        let path = remote::relative_repository_path(&root, file)?;
        let tracked = self.github.regular_files_at_commit(owner, repo, commit)?;
        let Some(blob) = tracked.get(&path) else {
            return Ok(None);
        };
        let raw = self.github.release_source_blob(owner, repo, &path, blob)?;
        let text = std::str::from_utf8(raw.as_ref())
            .with_context(|| format!("'{path}' at {commit} is not UTF-8 text"))?;
        Ok(Some(text.to_owned()))
    }

    fn pending_release_version(
        &self,
        options: &ReleaseOptions,
        base: &str,
        head: &str,
    ) -> Result<Option<Version>> {
        let owner = &options.owner;
        let repo = &options.repo;
        if self.github.find_open_pull_request(owner, repo, &options.release_branch, base)?.is_none()
            && !self.replacement_in_progress(options, base, head)?
        {
            return Ok(None);
        }
        Ok(Some(self.version_at_commit(options, head).context("invalid open release proposal")?))
    }

    /// The version in the root manifest of a commit, read from GitHub.
    fn version_at_commit(&self, options: &ReleaseOptions, sha: &str) -> Result<Version> {
        let owner = &options.owner;
        let repo = &options.repo;
        let tracked = self.github.regular_files_at_commit(owner, repo, sha)?;
        let blob =
            tracked.get("Cargo.toml").with_context(|| format!("commit {sha} has no Cargo.toml"))?;
        let raw = self.github.release_source_blob(owner, repo, "Cargo.toml", blob)?;
        version_in_manifest(raw.as_ref())
            .with_context(|| format!("could not read the version in Cargo.toml at {sha}"))
    }

    /// Whether the latest closed release pull request was closed by a
    /// replacement whose proposal commit is still the release branch head.
    ///
    /// A replacement closes the stale pull request before it opens the next
    /// one. A run that reads the branch in that gap, or after the replacement
    /// failed to open, finds no open proposal. The marker written into the
    /// closed pull request's body tells it that the proposal at `head` is
    /// still pending. A proposal someone closed by hand carries no marker, so
    /// its version is not brought back.
    fn replacement_in_progress(
        &self,
        options: &ReleaseOptions,
        base: &str,
        head: &str,
    ) -> Result<bool> {
        let closed = self.github.find_latest_closed_pull_request(
            &options.owner,
            &options.repo,
            &options.release_branch,
            base,
        )?;
        let Some(closed) = closed.filter(|closed| !closed.merged) else {
            return Ok(false);
        };
        let Some(replacement) = parse_replacement_marker(&closed.body) else {
            return Ok(false);
        };
        let marked = replacement.commit;
        // A person may reopen a marked proposal and close it again by hand
        // before any run rewrites its body. That closure discards the version
        // even though the marker is still there. The replacing run names the
        // account that closed the proposal and when, so any later closure,
        // even by the same account, no longer matches.
        let actors =
            self.github.pull_request_actors(&options.owner, &options.repo, closed.number)?;
        let Some(latest_closer) = actors.closer.as_deref() else {
            return Ok(false);
        };
        let matches = if let Some(closure) = replacement.closure {
            closure.closer == latest_closer
                && actors.closed_at.as_deref() == Some(closure.closed_at)
        } else {
            // The run that wrote this marker stopped, or has not yet got,
            // to stamping it. The marker went on in the same request as the
            // close, so a proposal that was never reopened has had only that
            // closure, whichever account made it. Once reopened, the latest
            // closure may be a person's, so stop rather than guess.
            if self.github.pull_request_was_reopened(
                &options.owner,
                &options.repo,
                closed.number,
            )? {
                bail!(
                    "release pull request #{} carries an unstamped replacement marker but was reopened since, so it is unclear whether its last closure was the replacement's; delete the marker line from its body to drop its version, or reopen it to keep its version",
                    closed.number
                );
            }
            true
        };
        if !matches {
            return Ok(false);
        }
        // A recovery run that failed to open the replacement may have moved
        // the branch on from the marked commit. Its proposal still descends
        // from the marked one, so the replacement is still pending.
        if marked == head {
            return Ok(true);
        }
        self.github.is_ancestor(&options.owner, &options.repo, marked, head)
    }

    fn version_rewrite_plan(
        &self,
        options: &ReleaseOptions,
        analysis: &Analysis,
        next_version: &str,
    ) -> Result<versioning::VersionRewritePlan> {
        // Legacy manual dry runs can still inspect local data. An explicit
        // candidate preview uses the same immutable-source checks as a writer.
        if options.dry_run && analysis.preview_sources.is_none() {
            return versioning::plan_read_only_rewrite(&options.repo_root, next_version);
        }
        let repo_root = options.repo_root.canonicalize()?;
        let tracked = match &analysis.preview_sources {
            Some(tracked) => tracked.clone(),
            None => self.github.regular_files_at_commit(
                &options.owner,
                &options.repo,
                &analysis.head_sha,
            )?,
        };
        if !options.dry_run
            && versioning::tracked_nested_lockfiles(&tracked.keys().cloned().collect())
                .next()
                .is_none()
        {
            return versioning::plan_version_rewrite(&options.repo_root, next_version);
        }
        let rewrite = versioning::plan_version_rewrite_in_tree(
            &repo_root,
            next_version,
            &tracked.keys().cloned().collect(),
        )?;
        self.github.validate_release_sources(
            &options.owner,
            &options.repo,
            &repo_root,
            &tracked,
            &rewrite.original_files,
        )?;
        Ok(rewrite.plan)
    }

    /// Tag the version the manifest already holds, without bumping it. The
    /// bump landed in an earlier [`ReleasePhase::Bump`] run, so a runtime image
    /// built from this exact version already exists and can be pinned into the
    /// commit the tag points at.
    fn release_manifest_version(
        &self,
        options: &ReleaseOptions,
        analysis: Analysis,
    ) -> Result<ReleaseReport> {
        let mut report = initial_report(&analysis, None);
        let version = analysis.current.clone();
        let tag = format!("{}{version}", options.tag_prefix);
        report.notes = Some(release_notes(options, &tag, &analysis));
        report.next_version = Some(version.to_string());
        report.tag = Some(tag.clone());

        if self.tag_exists(options, &tag)? {
            report.outcome = ReleaseOutcome::SkippedTagExists;
            return Ok(report);
        }

        // No version rewrite: the manifest is already at the released version,
        // so only the caller's extra files are staged. With none to stage the
        // tag lands on the existing head instead of an empty commit.
        let file_updates = extra_file_updates(&options.repo_root, &options.extra_files, &[])?;

        let propose_files =
            options.create_pr && options.phase == ReleasePhase::Tag && !file_updates.is_empty();
        let (action, release_branch_head) = if propose_files {
            (
                ReleaseAction::ProposeReleasePullRequest {
                    release_branch: options.release_branch.clone(),
                    base: analysis.branch.clone(),
                },
                self.github.reference_sha(
                    &options.owner,
                    &options.repo,
                    &format!("heads/{}", options.release_branch),
                )?,
            )
        } else {
            (ReleaseAction::TagManifestVersion { branch: analysis.branch.clone() }, None)
        };
        self.prepare_and_publish(
            options,
            &PreparedRelease {
                branch: analysis.branch,
                head_sha: analysis.head_sha,
                next_version: version,
                tag,
                file_updates,
                action,
                release_branch_head,
            },
            report,
        )
    }

    /// Record the files and the action the run takes, then stop for a dry run
    /// or publish the prepared release.
    fn prepare_and_publish(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        mut report: ReleaseReport,
    ) -> Result<ReleaseReport> {
        report.files_updated =
            prepared.file_updates.iter().map(|update| update.file.clone()).collect();
        report.action = Some(prepared.action.clone());

        if options.dry_run {
            report.outcome = ReleaseOutcome::DryRun;
            return Ok(report);
        }

        self.publish(options, prepared, &mut report)?;
        Ok(report)
    }

    fn tag_exists(&self, options: &ReleaseOptions, tag: &str) -> Result<bool> {
        Ok(self
            .github
            .reference_sha(&options.owner, &options.repo, &format!("tags/{tag}"))?
            .is_some())
    }

    /// Read the branch head, the manifest version, the latest release tag, and
    /// the commits since that tag (or the recent history before the first
    /// release).
    fn analyze(
        &self,
        options: &ReleaseOptions,
        expected_head: Option<&str>,
        analysis_sha: Option<&str>,
    ) -> Result<Analysis> {
        let owner = &options.owner;
        let repo = &options.repo;
        let (branch, head_sha, base_advanced) =
            self.analysis_source(options, expected_head, analysis_sha)?;
        // The branch can move on at any time until the tag is written, so bind
        // the version to the commit whenever this run may still tag it then.
        let immutable = analysis_sha.is_some() || self.tags_behind_head(options);
        let (preview_sources, current_version) =
            self.analysis_manifest(options, &head_sha, immutable)?;
        let current = Version::parse(&current_version).with_context(|| {
            format!("invalid current version '{current_version}' in Cargo.toml")
        })?;

        let last_tag = self.github.latest_semver_tag(owner, repo, &options.tag_prefix)?;
        let last_released = last_tag
            .as_ref()
            .and_then(|tag| tag.name.strip_prefix(options.tag_prefix.as_str()))
            .and_then(|version| Version::parse(version).ok());
        let range = match &last_tag {
            Some(tag) => self.github.compare_commit_history(
                owner,
                repo,
                &tag.name,
                &head_sha,
                MAX_COMPARE_PAGES,
            )?,
            None => {
                self.github.list_commit_history(owner, repo, &head_sha, MAX_FIRST_RELEASE_PAGES)?
            }
        };
        let truncated = range.truncated;
        let commits = if options.create_pr {
            conventional::classify_reviewed_history(&range.commits, |sha, number, title| {
                self.github.merged_pull_request_matches(owner, repo, number, sha, title)
            })?
        } else {
            let range = crate::github::CommitRange::from(range);
            conventional::classify_commits(&range.commits)
        };

        Ok(Analysis {
            branch,
            head_sha,
            base_advanced,
            preview_sources,
            current_version,
            current,
            last_tag: last_tag.map(|tag| tag.name),
            last_released,
            commits,
            truncated,
        })
    }

    /// Resolve history independently from manifest loading so both keep one
    /// explicit immutable source, while writers retain the current-head guard.
    /// The flag says that the base branch has moved past the returned commit.
    fn analysis_source(
        &self,
        options: &ReleaseOptions,
        expected_head: Option<&str>,
        analysis_sha: Option<&str>,
    ) -> Result<(String, String, bool)> {
        let branch = match options.base_branch.as_deref().map(str::trim) {
            Some(branch) if !branch.is_empty() => branch.to_owned(),
            _ => self.github.default_branch(&options.owner, &options.repo)?,
        };
        let head_sha = match analysis_sha {
            Some(sha) => sha.to_owned(),
            None => self.github.branch_head_sha(&options.owner, &options.repo, &branch)?,
        };
        if let Some(expected) = expected_head {
            if head_sha != expected
                && self.tags_behind_head(options)
                && self.github.is_ancestor(&options.owner, &options.repo, expected, &head_sha)?
            {
                return Ok((branch, expected.to_owned(), true));
            }
            anyhow::ensure!(
                head_sha == expected,
                "release branch '{branch}' head {head_sha} does not match expected head {expected}; validate the current head before releasing"
            );
        }
        Ok((branch, head_sha, false))
    }

    /// Authenticate and parse the same root-manifest snapshot for previews and
    /// for a run that may tag a commit the branch has moved past. The version
    /// decides the tag there, so a checkout of another commit must not supply it.
    fn analysis_manifest(
        &self,
        options: &ReleaseOptions,
        head_sha: &str,
        immutable: bool,
    ) -> Result<(Option<BTreeMap<String, String>>, String)> {
        if !immutable {
            return Ok((None, versioning::current_version(&options.repo_root)?));
        }
        let tracked =
            self.github.regular_files_at_commit(&options.owner, &options.repo, head_sha)?;
        let root = options.repo_root.canonicalize()?;
        let manifest = root.join("Cargo.toml");
        let contents = fs::read_to_string(&manifest)?;
        let originals = BTreeMap::from([(manifest, contents.clone())]);
        self.github.validate_release_sources(
            &options.owner,
            &options.repo,
            &root,
            &tracked,
            &originals,
        )?;
        Ok((Some(tracked), versioning::current_version_from_source(&contents)?))
    }

    /// Publish the prepared release. The cheap head re-read gives a clear
    /// skip; the fast-forward-only ref update is the authoritative
    /// compare-and-swap against a branch that advanced mid-run.
    fn publish(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        report: &mut ReleaseReport,
    ) -> Result<()> {
        let staged = !prepared.file_updates.is_empty();
        let commit_sha =
            if staged { self.build_commit(options, prepared)? } else { prepared.head_sha.clone() };

        let current_head =
            self.github.branch_head_sha(&options.owner, &options.repo, &prepared.branch)?;
        // A tag on a merged release stays right when the branch moves on. A
        // commit or a proposal built on the old head does not.
        let tag_still_valid = current_head != prepared.head_sha
            && !staged
            && self.tags_behind_head(options)
            && matches!(prepared.action, ReleaseAction::TagManifestVersion { .. })
            && self.github.is_ancestor(
                &options.owner,
                &options.repo,
                &prepared.head_sha,
                &current_head,
            )?;
        if current_head != prepared.head_sha && !tag_still_valid {
            report.outcome = ReleaseOutcome::SkippedRace;
            return Ok(());
        }
        // Nothing may come between this check and the tag: GitHub has no way to
        // create a tag only if a branch has not moved.
        if tag_still_valid
            && let Some(skip) = self.superseded_at_tip(
                options,
                &prepared.branch,
                &prepared.head_sha,
                &prepared.next_version,
                current_head,
            )?
        {
            report.outcome = ReleaseOutcome::SkippedAdvancedBase(skip);
            return Ok(());
        }
        report.commit_sha = Some(commit_sha.clone());

        if matches!(prepared.action, ReleaseAction::ProposeReleasePullRequest { .. }) {
            return self.publish_pull_request(options, prepared, &commit_sha, report);
        }

        if staged
            && !self.github.update_ref_fast_forward(
                &options.owner,
                &options.repo,
                &format!("heads/{}", prepared.branch),
                &commit_sha,
            )?
        {
            report.outcome = ReleaseOutcome::SkippedRace;
            return Ok(());
        }

        if options.phase == ReleasePhase::Bump {
            report.outcome = ReleaseOutcome::VersionCommitted;
            return Ok(());
        }

        self.finalize(options, prepared, &commit_sha, report)
    }

    fn publish_pull_request(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        commit_sha: &str,
        report: &mut ReleaseReport,
    ) -> Result<()> {
        let owner = &options.owner;
        let repo = &options.repo;
        let branch_ref = format!("heads/{}", options.release_branch);
        if !self.update_release_branch(
            owner,
            repo,
            &branch_ref,
            prepared.release_branch_head.as_deref(),
            commit_sha,
        )? {
            report.outcome = ReleaseOutcome::SkippedRace;
            return Ok(());
        }

        let (title, change) = if options.phase == ReleasePhase::Tag {
            (
                format!("chore(release): prepare artifacts for {}", prepared.tag),
                format!(
                    "This PR records the release files for `{}`. After review and merge into `{}`, the release workflow revalidates the resulting commit before publishing.",
                    prepared.tag, prepared.branch
                ),
            )
        } else {
            (
                format!("chore(release): {}", prepared.tag),
                format!(
                    "This PR updates the package version from `{}` to `{}`. Merging it into `{}` allows the release workflow to publish the tag and GitHub release.",
                    report.current_version, prepared.next_version, prepared.branch
                ),
            )
        };
        let notes = report.notes.clone().unwrap_or_default();
        let body = if options.phase == ReleasePhase::All {
            format!(
                "Automated release update for `{}`.\n\n{change}\n\n{notes}\n\n<!-- automated-release-branch: {} -->",
                prepared.tag, options.release_branch,
            )
        } else {
            format!(
                "## Summary\n\n{change}\n\n## Validation\n\n- Proposal base: `{}`. Its GitHub checks and this PR's checks are reviewed separately.\n- `make ci` was not run locally.\n\n## Checklist\n\n- [ ] Review the proposed release files and their GitHub checks.\n- [ ] Review the hosted Security and Docker results.\n- [x] No documentation or template bootstrap changes are needed for this release proposal.\n\n{notes}\n\n<!-- automated-release-branch: {} -->",
                prepared.head_sha, options.release_branch,
            )
        };
        let Some(pull_request) = self.upsert_release_pull_request(
            owner,
            repo,
            &ProposalRefs {
                head: &options.release_branch,
                base: &prepared.branch,
                base_sha: &prepared.head_sha,
                commit_sha,
            },
            &title,
            &body,
            report,
        )?
        else {
            report.outcome = ReleaseOutcome::SkippedRace;
            return Ok(());
        };
        report.pull_request_number = Some(pull_request.number);
        report.pull_request_url = Some(pull_request.url);
        report.release_branch = Some(options.release_branch.clone());
        Ok(())
    }

    fn update_release_branch(
        &self,
        owner: &str,
        repo: &str,
        branch_ref: &str,
        previous_head: Option<&str>,
        commit_sha: &str,
    ) -> Result<bool> {
        if previous_head == Some(commit_sha) {
            // Nothing to move, but another run may have moved it meanwhile.
            let head = self.github.reference_sha(owner, repo, branch_ref)?;
            return Ok(head.as_deref() == Some(commit_sha));
        }
        if previous_head.is_some() {
            return self.github.update_ref_fast_forward(owner, repo, branch_ref, commit_sha);
        }
        match self.github.create_ref(owner, repo, branch_ref, commit_sha) {
            Ok(()) => Ok(true),
            Err(error) => {
                if self.github.reference_sha(owner, repo, branch_ref)?.is_some() {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// Opens, refreshes or replaces the release pull request. `None` means a
    /// newer run moved the release branch first and owns the pull request.
    fn upsert_release_pull_request(
        &self,
        owner: &str,
        repo: &str,
        refs: &ProposalRefs<'_>,
        title: &str,
        body: &str,
        report: &mut ReleaseReport,
    ) -> Result<Option<crate::github::PullRequestInfo>> {
        let ProposalRefs { head, base, base_sha, commit_sha } = *refs;
        let existing = self.github.find_open_pull_request(owner, repo, head, base)?;
        let Some(existing) = existing else {
            let created = self.github.create_pull_request(owner, repo, title, body, head, base)?;
            report.outcome = ReleaseOutcome::PullRequestCreated;
            return Ok(Some(created));
        };
        // GitHub keeps the base it recorded when the pull request was opened.
        // Once the base branch has moved past it, the stale-review rule
        // dismisses every approval ("The merge-base changed after approval"),
        // so a refreshed proposal could never be approved. Replace it with a
        // pull request opened from the current base instead.
        if existing.base_sha.as_deref().is_some_and(|recorded| recorded != base_sha) {
            // An overlapping run that analyzed a newer base may have advanced
            // the branch and opened its own replacement since this run's
            // update. Leave that pull request alone.
            let branch_head = self.github.reference_sha(owner, repo, &format!("heads/{head}"))?;
            if branch_head.as_deref() != Some(commit_sha) {
                return Ok(None);
            }
            let closing_body = format!(
                "{body}\n\nReplaced by a pull request opened from the current `{base}`.\n\n{}",
                replacement_marker(commit_sha)
            );
            let closed_at = self.github.close_pull_request_with_body(
                owner,
                repo,
                existing.number,
                &closing_body,
            )?;
            let closure = self.stamp_replacement_closer(
                owner,
                repo,
                existing.number,
                &closing_body,
                commit_sha,
                closed_at.as_deref(),
            );
            // Someone acted on the proposal after this run closed it. Leave
            // their action in place and open nothing; the next run starts over.
            if closure == ReplacementClosureCheck::Superseded {
                return Ok(None);
            }
            let replacement_body = format!(
                "{body}\n\nReplaces #{} because `{base}` moved past the base GitHub recorded for it.",
                existing.number
            );
            return match self.github.create_pull_request(
                owner,
                repo,
                title,
                &replacement_body,
                head,
                base,
            ) {
                Ok(created) => {
                    report.outcome = ReleaseOutcome::PullRequestCreated;
                    Ok(Some(created))
                }
                // Reopen the proposal so the next run still finds it and keeps
                // any version selected there.
                Err(error) => {
                    // An overlapping run that read the branch in the gap may
                    // have opened the replacement first.
                    if self.github.find_open_pull_request(owner, repo, head, base)?.is_some() {
                        return Ok(None);
                    }
                    // Drop the marker again, so closing the reopened
                    // proposal by hand later still discards its version.
                    match self.github.reopen_pull_request_with_body(
                        owner,
                        repo,
                        existing.number,
                        body,
                    ) {
                    Ok(()) => Err(error.context(format!(
                        "could not open a replacement for release pull request #{}; reopened it",
                        existing.number
                    ))),
                    Err(reopen_error) => Err(error.context(format!(
                        "could not open a replacement for release pull request #{} or reopen it: {reopen_error:#}",
                        existing.number
                    ))),
                    }
                }
            };
        }
        let updated = self.github.update_pull_request(owner, repo, existing.number, title, body)?;
        report.outcome = ReleaseOutcome::PullRequestUpdated;
        Ok(Some(updated))
    }

    /// Names the account that just closed a stale proposal, and when, in its
    /// marker, so a later run can tell that closure from any later one made
    /// by hand, even after the repository switches release tokens. This is best effort: if it
    /// fails, the unstamped marker still keeps the version while the proposal
    /// has never been reopened.
    fn stamp_replacement_closer(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
        closing_body: &str,
        commit_sha: &str,
        closed_at: Option<&str>,
    ) -> ReplacementClosureCheck {
        // Only this run's own closure may be stamped. Someone may reopen, or
        // reopen and close, the proposal before the closer is read. GitHub
        // then reports no closing time or another one.
        let Some(own_closure) = closed_at else {
            return ReplacementClosureCheck::Unconfirmed;
        };
        let Ok(actors) = self.github.pull_request_actors(owner, repo, number) else {
            return ReplacementClosureCheck::Unconfirmed;
        };
        if actors.closed_at.as_deref() != Some(own_closure) {
            return ReplacementClosureCheck::Superseded;
        }
        let Some(closer) = actors.closer.filter(|login| is_marker_login(login)) else {
            return ReplacementClosureCheck::Unconfirmed;
        };
        let Some(closed_at) = actors.closed_at.filter(|time| is_marker_time(time)) else {
            return ReplacementClosureCheck::Unconfirmed;
        };
        let Some(unstamped) = closing_body.strip_suffix(&replacement_marker(commit_sha)) else {
            return ReplacementClosureCheck::Unconfirmed;
        };
        let closure = ReplacementClosure { closer: &closer, closed_at: &closed_at };
        let stamped = format!("{unstamped}{}", replacement_marker_by(commit_sha, closure));
        // Only the body changes: someone may have reopened the proposal since
        // the closure was read, and the stamp must not close it again.
        if self.github.update_pull_request_body(owner, repo, number, &stamped).is_ok() {
            ReplacementClosureCheck::Stamped
        } else {
            ReplacementClosureCheck::Unconfirmed
        }
    }

    fn build_commit(&self, options: &ReleaseOptions, prepared: &PreparedRelease) -> Result<String> {
        let owner = &options.owner;
        let repo = &options.repo;
        let repo_root = options.repo_root.canonicalize().with_context(|| {
            format!("failed to resolve repository root '{}'", options.repo_root.display())
        })?;

        let base_tree_sha = self.github.commit_tree_sha(owner, repo, &prepared.head_sha)?;
        let mut tree_entries = Vec::new();
        for update in &prepared.file_updates {
            let path = remote::relative_repository_path(&repo_root, &update.file)?;
            let blob_sha = self.github.create_blob(owner, repo, &update.updated_content)?;
            tree_entries.push(TreeEntry { path, sha: blob_sha });
        }
        let tree_sha = self.github.create_tree(owner, repo, &base_tree_sha, &tree_entries)?;

        let message =
            options.commit_message.replace("{version}", &prepared.next_version.to_string());
        // Another check on the same commit can finish after the proposal was
        // made. An equal proposal stays, because a new commit would dismiss its
        // approval and start its checks again.
        if options.create_pr
            && let Some(previous) = prepared.release_branch_head.as_deref()
        {
            let proposal = self.github.commit_facts(owner, repo, previous)?;
            if proposal.tree == tree_sha
                && proposal.first_parent.as_deref() == Some(prepared.head_sha.as_str())
                && proposal.message.trim_end() == message.trim_end()
            {
                return Ok(previous.to_owned());
            }
        }

        let mut parents = vec![prepared.head_sha.as_str()];
        // The tree comes from the current base, but retaining the old proposal as
        // a parent makes refreshing the automation ref a fast-forward. A competing
        // refresh based on the same old proposal cannot replace a newer commit.
        if let Some(previous) = prepared.release_branch_head.as_deref()
            && previous != prepared.head_sha
        {
            parents.push(previous);
        }
        self.github.create_commit_with_parents(owner, repo, &message, &tree_sha, parents)
    }

    fn finalize(
        &self,
        options: &ReleaseOptions,
        prepared: &PreparedRelease,
        commit_sha: &str,
        report: &mut ReleaseReport,
    ) -> Result<()> {
        let owner = &options.owner;
        let repo = &options.repo;
        let notes = report.notes.clone().unwrap_or_default();
        let Some(release) = self.tag_and_publish(options, prepared, commit_sha, &notes)? else {
            report.outcome = ReleaseOutcome::SkippedTagExists;
            report.commit_sha = None;
            return Ok(());
        };
        report.release_url = Some(release.url);

        // The release is out, and a rerun skips a version that has its tag. So
        // an alias problem is a warning, and the run still reports the release.
        if options.update_major_alias {
            let alias = format!("{}{}", options.tag_prefix, prepared.next_version.major);
            let problem = match self.move_alias_forward(owner, repo, &alias, commit_sha) {
                Ok(AliasUpdate::Moved) => {
                    report.major_alias = Some(alias.clone());
                    None
                }
                Ok(AliasUpdate::AlreadyThere) => None,
                Ok(AliasUpdate::Stuck) => {
                    Some(String::from("it is not on a commit before this release"))
                }
                Err(error) => Some(format!("{error:#}")),
            };
            report.major_alias_warning =
                problem.map(|problem| format!("major alias tag {alias} was not moved: {problem}"));
        }
        report.outcome = ReleaseOutcome::Released;
        Ok(())
    }

    /// Point the alias tag at `commit_sha`, unless it already points there or
    /// to a later commit.
    ///
    /// Another run can release a later commit at any time, so the update only
    /// ever goes forward. GitHub's REST API has no update that depends on the
    /// old value, so an alias on a separate history is left alone: forcing it
    /// could undo what another run did since it was read.
    fn move_alias_forward(
        &self,
        owner: &str,
        repo: &str,
        alias: &str,
        commit_sha: &str,
    ) -> Result<AliasUpdate> {
        let alias_ref = format!("tags/{alias}");
        if self.github.reference_sha(owner, repo, &alias_ref)?.is_none() {
            let created = self.github.create_ref(owner, repo, &alias_ref, commit_sha);
            // Another run may have created it since; then it moves like any other.
            if created.is_ok() || self.github.reference_sha(owner, repo, &alias_ref)?.is_none() {
                return created.map(|()| AliasUpdate::Moved);
            }
        }
        let full_ref = format!("refs/{alias_ref}");
        if self.github.is_ancestor(owner, repo, commit_sha, &full_ref)? {
            return Ok(AliasUpdate::AlreadyThere);
        }
        if self.github.update_ref_fast_forward(owner, repo, &alias_ref, commit_sha)? {
            return Ok(AliasUpdate::Moved);
        }
        if self.github.is_ancestor(owner, repo, commit_sha, &full_ref)? {
            return Ok(AliasUpdate::AlreadyThere);
        }
        Ok(AliasUpdate::Stuck)
    }
}

/// What a release did with the moving major alias tag.
enum AliasUpdate {
    Moved,
    /// It already holds this release or a later one.
    AlreadyThere,
    /// It cannot move forward to this release, so a person has to decide.
    Stuck,
}

/// Release notes for `tag`, without the automation's own version-bump commits.
fn release_notes(options: &ReleaseOptions, tag: &str, analysis: &Analysis) -> String {
    let commits = without_release_commits(&analysis.commits, &options.commit_message);
    conventional::release_notes(tag, &commits, analysis.truncated)
}

/// Drop the commits that are this tool's own version bumps: the first line of
/// `commit_message` rendered for any version, also as squash-merged from a
/// release pull request (`chore: release v1.2.3 (#42)`). The tag phase and a
/// merged release pull request both release a range that contains the bump
/// commit, and listing it under "Maintenance" would only repeat the title.
fn without_release_commits(
    commits: &[ConventionalCommit],
    commit_message: &str,
) -> Vec<ConventionalCommit> {
    let template = commit_message.lines().next().unwrap_or_default().trim();
    let pattern = template
        .split("{version}")
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?");
    let Ok(release_commit) = Regex::new(&format!(r"^{pattern}(?: \(#\d+\))?$")) else {
        return commits.to_vec();
    };
    commits.iter().filter(|commit| !release_commit.is_match(&commit.subject)).cloned().collect()
}

fn version_in_manifest(raw: &[u8]) -> Result<Version> {
    let source = std::str::from_utf8(raw).context("Cargo.toml is not UTF-8")?;
    let version = versioning::current_version_from_source(source)?;
    Version::parse(&version).with_context(|| format!("invalid version '{version}'"))
}

/// A report that releases nothing yet; callers fill in what the run decides.
fn initial_report(analysis: &Analysis, bump: Option<BumpLevel>) -> ReleaseReport {
    ReleaseReport {
        outcome: ReleaseOutcome::SkippedNoReleasableChanges,
        action: None,
        current_version: analysis.current_version.clone(),
        next_version: None,
        bump,
        tag: None,
        major_alias: None,
        major_alias_warning: None,
        commit_sha: None,
        release_url: None,
        pull_request_number: None,
        pull_request_url: None,
        release_branch: None,
        notes: None,
        commits_analyzed: analysis.commits.len(),
        commit_range_truncated: analysis.truncated,
        files_updated: Vec::new(),
    }
}

/// Read `extra_files` from the working tree so they ride along in the release
/// commit. Paths the version rewrite already covers are skipped: the rewrite
/// holds the bumped version, and staging a stale working-tree copy of the same
/// path would silently revert it.
fn extra_file_updates(
    repo_root: &Path,
    extra_files: &[PathBuf],
    planned: &[FileUpdate],
) -> Result<Vec<FileUpdate>> {
    if extra_files.is_empty() {
        return Ok(Vec::new());
    }

    let repo_root = repo_root
        .canonicalize()
        .with_context(|| format!("failed to resolve repository root '{}'", repo_root.display()))?;

    let mut updates = Vec::new();
    for extra_file in extra_files {
        let path =
            if extra_file.is_absolute() { extra_file.clone() } else { repo_root.join(extra_file) };
        let path = path.canonicalize().with_context(|| {
            format!("failed to resolve release file '{}'", extra_file.display())
        })?;
        // Keeps the commit inside the repository even when a caller passes an
        // absolute path or one containing `..`.
        remote::relative_repository_path(&repo_root, &path)?;

        if planned.iter().any(|update| update.file == path)
            || updates.iter().any(|update: &FileUpdate| update.file == path)
        {
            continue;
        }

        let updated_content = fs::read_to_string(&path)
            .with_context(|| format!("failed to read release file '{}'", path.display()))?;
        updates.push(FileUpdate { file: path, updated_content });
    }

    Ok(updates)
}

fn validate_release_branch(branch: &str) -> Result<()> {
    if branch != AUTOMATED_RELEASE_BRANCH_PREFIX
        && !branch.starts_with(&format!("{AUTOMATED_RELEASE_BRANCH_PREFIX}/"))
    {
        anyhow::bail!(
            "automated release branch '{branch}' must use the reserved '{AUTOMATED_RELEASE_BRANCH_PREFIX}/' prefix"
        );
    }
    Ok(())
}

// Tests live in a sibling file to keep this module within the repository's
// file-size lint budget; they remain `super::`-scoped unit tests.
#[cfg(test)]
#[path = "release_tests.rs"]
#[allow(clippy::significant_drop_tightening)]
mod tests;

const REPLACEMENT_MARKER_PREFIX: &str = "<!-- automated-release-replacing: ";
const REPLACEMENT_MARKER_SUFFIX: &str = " -->";

/// The marker a replacement writes into the release pull request it closes,
/// naming the proposal commit that is still pending.
fn replacement_marker(commit_sha: &str) -> String {
    format!("{REPLACEMENT_MARKER_PREFIX}{commit_sha}{REPLACEMENT_MARKER_SUFFIX}")
}

/// The proposal commit named by the last replacement marker in `body`.
/// A replacement marker: the pending proposal commit and, once the replacing
/// run has stamped it, the closure it made.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) struct ReplacementMarker<'a> {
    pub(crate) commit: &'a str,
    pub(crate) closure: Option<ReplacementClosure<'a>>,
}

/// What the replacing run learned about its own closure of a stale proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplacementClosureCheck {
    /// The marker now names the account and time of this run's closure.
    Stamped,
    /// The closure could not be read or stamped. The marker stays unstamped.
    Unconfirmed,
    /// GitHub shows the proposal reopened, or closed at another time, since
    /// this run closed it.
    Superseded,
}

/// The account that closed a stale proposal and the time GitHub recorded.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub(crate) struct ReplacementClosure<'a> {
    pub(crate) closer: &'a str,
    pub(crate) closed_at: &'a str,
}

fn replacement_marker_by(commit_sha: &str, closure: ReplacementClosure<'_>) -> String {
    format!(
        "{REPLACEMENT_MARKER_PREFIX}{commit_sha} by {} at {}{REPLACEMENT_MARKER_SUFFIX}",
        closure.closer, closure.closed_at
    )
}

/// GitHub logins are letters, digits and hyphens; app accounts end in `[bot]`.
fn is_marker_login(login: &str) -> bool {
    let name = login.strip_suffix("[bot]").unwrap_or(login);
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// GitHub's RFC 3339 timestamps, such as `2026-12-25T10:00:00Z`.
fn is_marker_time(time: &str) -> bool {
    !time.is_empty()
        && time.chars().all(|c| c.is_ascii_digit() || matches!(c, 'T' | 'Z' | ':' | '-' | '+'))
}

fn parse_replacement_marker(body: &str) -> Option<ReplacementMarker<'_>> {
    // The replacement appends its marker as the body's last line, after the
    // proposal's own branch trailer. Text earlier in the body, such as a
    // commit subject in the release notes, never counts as a marker.
    let content = body
        .trim_end()
        .strip_suffix(REPLACEMENT_MARKER_SUFFIX)?
        .rsplit_once(REPLACEMENT_MARKER_PREFIX)?
        .1;
    let (commit, closure) = match content.split_once(" by ") {
        Some((commit, stamp)) => {
            let (closer, closed_at) = stamp.split_once(" at ")?;
            if !is_marker_login(closer) || !is_marker_time(closed_at) {
                return None;
            }
            (commit, Some(ReplacementClosure { closer, closed_at }))
        }
        None => (content, None),
    };
    (!commit.is_empty() && commit.chars().all(|c| c.is_ascii_alphanumeric()))
        .then_some(ReplacementMarker { commit, closure })
}

#[cfg(test)]
fn replacement_marker_commit(body: &str) -> Option<&str> {
    parse_replacement_marker(body).map(|marker| marker.commit)
}

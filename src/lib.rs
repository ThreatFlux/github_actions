//! GitHub Actions maintenance primitives.
//!
//! This is the library behind the `github-actions-maintainer` command:
//!
//! - [`WorkflowPinner`] resolves floating `uses:` references to immutable commit
//!   SHAs and keeps the original ref in an inline comment.
//! - [`WorkflowUpdater`], [`CargoUpdater`] and [`VersionPinUpdater`] report and
//!   apply newer action, cargo and declared versions.
//! - [`RemoteUpdatePublisher`] publishes those updates as a pull request.
//! - [`PolicyScanner`] reports workflow policy findings.
//! - [`ReleasePublisher`] cuts releases from conventional commits.

pub mod apt;
mod base_files;
pub mod cargo;
mod cargo_configuration;
mod changelog;
mod checkout_copy;
pub mod conventional;
pub mod crates_io;
pub mod github;
pub mod lockfiles;
pub mod model;
mod package_sources;
pub mod pinning;
pub mod policy;
pub mod release;
pub mod remote;
mod resolver;
mod tracked_files;
pub mod update;
mod version_pin_config;
pub mod version_pins;
pub mod versioning;
pub mod workflow;

pub use apt::AptClient;
pub use base_files::BaseFiles;
pub use cargo::{CargoDependencyEntry, CargoUpdateOptions, CargoUpdateReport, CargoUpdater};
pub use conventional::{BumpLevel, CommitKind, ConventionalCommit};
pub use crates_io::CratesIoClient;
pub use github::{CommitInfo, CommitRange, GitHubClient, ReleaseInfo, TagInfo};
pub use lockfiles::{LockfilePlan, find_lockfiles, plan_lockfiles, refresh_lockfiles};
pub use model::{
    FileUpdate, PinChange, PinReport, PolicySeverity, PolicyViolation, PolicyViolationType,
    ScriptType, ScriptUsage, UpdateChange, UpdateChangeKind, WorkflowAction,
};
pub use pinning::{PinMode, PinOptions, WorkflowPinner};
pub use policy::{PolicyOptions, PolicyReport, PolicyScanner, PolicySummary};
pub use release::{
    AdvancedBaseSkip, ReleaseAction, ReleaseOptions, ReleaseOutcome, ReleasePhase,
    ReleasePublisher, ReleaseReport, TagStyle,
};
pub use remote::{PullRequestOptions, PullRequestResult, RemoteUpdatePublisher};
pub use update::{
    UpdateMode, UpdateOptions, UpdateReport, VersionEntry, WorkflowUpdater, write_file_updates,
};
pub use version_pins::{
    VersionPinEntry, VersionPinFailure, VersionPinOptions, VersionPinReport, VersionPinUpdater,
};
pub use versioning::{VersionRewritePlan, current_version, plan_version_rewrite};

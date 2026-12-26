//! GitHub Actions maintenance primitives.
//!
//! The first shipped capability is secure action pinning: resolve floating
//! `uses:` references to immutable commit SHAs while keeping the original ref in
//! an inline comment.

pub mod apt;
pub mod cargo;
pub mod conventional;
pub mod crates_io;
pub mod github;
pub mod model;
pub mod pinning;
pub mod policy;
pub mod release;
pub mod remote;
pub mod update;
mod version_pin_config;
pub mod version_pins;
pub mod versioning;
pub mod workflow;

pub use apt::AptClient;
pub use cargo::{
    CargoDependencyEntry, CargoUpdateOptions, CargoUpdateReport, CargoUpdater, apply_updates,
};
pub use conventional::{BumpLevel, CommitKind, ConventionalCommit};
pub use crates_io::CratesIoClient;
pub use github::{CommitInfo, CommitRange, GitHubClient, ReleaseInfo, TagInfo};
pub use model::{
    FileUpdate, PinChange, PinReport, PolicySeverity, PolicyViolation, PolicyViolationType,
    ScriptType, ScriptUsage, UpdateChange, UpdateChangeKind, WorkflowAction,
};
pub use pinning::{PinMode, PinOptions, WorkflowPinner};
pub use policy::{PolicyOptions, PolicyReport, PolicyScanner, PolicySummary};
pub use release::{
    ReleaseAction, ReleaseOptions, ReleaseOutcome, ReleasePhase, ReleasePublisher, ReleaseReport,
    TagStyle,
};
pub use remote::{
    PullRequestAction, PullRequestOptions, PullRequestResult, RemoteUpdatePublisher, update_digest,
};
pub use update::{UpdateMode, UpdateOptions, UpdateReport, VersionEntry, WorkflowUpdater};
pub use version_pins::{
    VersionPinEntry, VersionPinFailure, VersionPinOptions, VersionPinReport, VersionPinUpdater,
};
pub use versioning::{VersionRewritePlan, current_version, plan_version_rewrite};

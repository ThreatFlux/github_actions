mod input_env;
mod release_cli;
mod version_pins_cli;

// Tests live in a sibling file to keep this module readable; they remain
// `super::`-scoped unit tests.
#[cfg(test)]
#[path = "cli_tests.rs"]
mod cli_tests;

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use clap::{Args, Parser, Subcommand};
use github_actions_maintainer::{
    CargoUpdateOptions, CargoUpdater, CratesIoClient, FileUpdate, GitHubClient, LockfilePlan,
    PinMode, PinOptions, PolicyOptions, PolicyReport, PolicyScanner, PullRequestOptions,
    PullRequestResult, RemoteUpdatePublisher, UpdateChange, UpdateMode, UpdateOptions,
    WorkflowPinner, WorkflowUpdater, find_lockfiles, plan_lockfiles, refresh_lockfiles,
    write_file_updates,
};
use release_cli::{ReleaseArgs, run_release};

#[derive(Debug, Parser)]
#[command(
    author,
    version,
    about = "General-purpose GitHub Actions maintenance with secure pinning as the first feature."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    #[arg(long, env = "GITHUB_API_BASE_URL", hide = true, global = true)]
    github_api_base_url: Option<String>,

    #[arg(long, env = "CRATES_IO_API_BASE_URL", hide = true, global = true)]
    crates_api_base_url: Option<String>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Resolve floating GitHub Action refs to immutable commit SHAs.
    Pin(PinArgs),
    /// Update GitHub Actions to the latest release or tag, then pin them.
    // The root action calls `guarded-update` when a caller sets an input that
    // older runtime images ignore. They do not know that name, so they stop.
    #[command(alias = "guarded-update")]
    Update(UpdateArgs),
    /// Report current and latest versions for GitHub Actions in workflows.
    Status(StatusArgs),
    /// Scan workflows for script usage and baseline policy findings.
    Policy(PolicyArgs),
    /// Bump the Cargo version from conventional commits, then commit, tag, and
    /// publish a GitHub Release.
    // The same guard as `guarded-update`, for a caller that sets `changelog-file`.
    #[command(alias = "guarded-release")]
    Release(ReleaseArgs),
}

#[derive(Debug, Args)]
struct RepoArgs {
    /// Repository root to scan.
    #[arg(long, env = "INPUT_REPO", default_value = ".")]
    repo: PathBuf,

    /// Relative path to workflow files beneath the repository root.
    #[arg(long, env = "INPUT_WORKFLOWS-PATH", default_value = ".github/workflows")]
    workflows_path: PathBuf,

    /// GitHub token used to raise API rate limits; falls back to `GITHUB_TOKEN`.
    #[arg(long, env = "INPUT_TOKEN", hide_env_values = true)]
    token: Option<String>,

    /// Repository owner used for remote PR creation; falls back to `OWNER`.
    #[arg(long, env = "INPUT_OWNER")]
    owner: Option<String>,

    /// Repository name used for remote PR creation; falls back to `REPO_NAME`.
    #[arg(long = "repo-name", env = "INPUT_REPO-NAME")]
    repo_name: Option<String>,

    /// Create a branch and pull request remotely instead of rewriting files locally.
    #[arg(long, env = "INPUT_CREATE-PR", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    create_pr: bool,

    /// Override the base branch for remote PR creation.
    #[arg(long, env = "INPUT_BASE-BRANCH")]
    base_branch: Option<String>,

    /// Override the update branch name for remote PR creation.
    #[arg(long, env = "INPUT_BRANCH-NAME")]
    branch_name: Option<String>,

    /// Labels to add to a created pull request, comma-separated.
    #[arg(long, env = "INPUT_LABELS", default_value = "dependencies")]
    labels: String,

    /// Pull request title for remote update mode.
    #[arg(long, env = "INPUT_TITLE", default_value = "Update dependencies")]
    title: String,

    /// Commit message for remote update mode.
    #[arg(long, env = "INPUT_COMMIT-MESSAGE", default_value = "Update dependencies")]
    commit_message: String,
}

#[derive(Debug, Args)]
struct PinArgs {
    #[command(flatten)]
    repo: RepoArgs,

    #[command(flatten)]
    #[allow(dead_code)]
    targets: TargetArgs,

    /// Show changes without rewriting files.
    #[arg(long, env = "INPUT_DRY-RUN", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    dry_run: bool,
}

#[derive(Debug, Args)]
struct UpdateArgs {
    #[command(flatten)]
    repo: RepoArgs,

    #[command(flatten)]
    targets: TargetArgs,

    /// Show available updates without rewriting files.
    #[arg(long, env = "INPUT_DRY-RUN", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    dry_run: bool,

    /// Fail unless the version pin updates have this digest, which an earlier
    /// `update` printed.
    #[arg(long, env = "INPUT_EXPECTED-UPDATE-DIGEST")]
    expected_update_digest: Option<String>,
}

#[derive(Debug, Args)]
struct StatusArgs {
    #[command(flatten)]
    repo: RepoArgs,

    #[command(flatten)]
    targets: TargetArgs,

    #[arg(long, env = "INPUT_DRY-RUN", hide = true, default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    _dry_run: bool,
}

// Every field here is an independent action input, and one of them only exists
// to absorb the `--dry-run` the container action passes to every command, so
// there is no state machine to factor these into.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Args)]
struct PolicyArgs {
    #[command(flatten)]
    repo: RepoArgs,

    /// Report explicit Bash/sh and Python usage in `run:` and `shell:` blocks.
    #[arg(long, env = "INPUT_CHECK-SCRIPTS", default_value_t = true, num_args = 0..=1, default_missing_value = "true")]
    check_scripts: bool,

    /// Report unpinned actions, permission, and job timeout findings.
    #[arg(long, env = "INPUT_CHECK-POLICIES", default_value_t = true, num_args = 0..=1, default_missing_value = "true")]
    check_policies: bool,

    /// Exit non-zero when the scan reports any finding.
    #[arg(long, env = "INPUT_FAIL-ON-FINDINGS", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    fail_on_findings: bool,

    #[arg(long, env = "INPUT_DRY-RUN", hide = true, default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    _dry_run: bool,
}

// Each field is an independent action input.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Args, Clone, Default)]
struct TargetArgs {
    /// Include GitHub Actions workflow updates.
    #[arg(long = "github-actions", env = "INPUT_GITHUB-ACTIONS", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    github_actions: bool,

    /// Include cargo package dependency updates.
    #[arg(long, env = "INPUT_CARGO", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    cargo: bool,

    /// Include both GitHub Actions and cargo package updates.
    #[arg(long, env = "INPUT_ALL", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    all: bool,

    /// Check the versions declared in the version pins file, and nothing else.
    #[arg(long = "version-pins", env = "INPUT_VERSION-PINS", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    version_pins: bool,

    /// Version pin declarations, relative to the repository root. The default is
    /// `.github/version-pins.toml`.
    #[arg(long = "version-pins-file", env = "INPUT_VERSION-PINS-FILE")]
    version_pins_file: Option<PathBuf>,

    #[arg(long, env = "GITHUB_OUTPUT", hide = true)]
    github_output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
struct SelectedTargets {
    github_actions: bool,
    cargo: bool,
}

impl UpdateArgs {
    fn only_version_pins(&self) -> Result<bool> {
        let selected = self.targets.only_version_pins()?;
        ensure!(
            self.expected_update_digest.as_deref().is_none_or(|digest| !digest.trim().is_empty()),
            "the expected update digest is blank; leave it out to skip the check"
        );
        ensure!(
            selected || self.expected_update_digest.is_none(),
            "--expected-update-digest needs --version-pins"
        );
        Ok(selected)
    }
}

impl TargetArgs {
    fn only_version_pins(&self) -> Result<bool> {
        ensure!(
            !self.version_pins || !(self.github_actions || self.cargo || self.all),
            "--version-pins cannot be combined with another target; run them separately"
        );
        if let Some(file) = &self.version_pins_file {
            ensure!(self.version_pins, "--version-pins-file needs --version-pins");
            ensure!(!file.to_string_lossy().trim().is_empty(), "the version pins file is blank");
        }
        Ok(self.version_pins)
    }

    const fn resolve(&self) -> SelectedTargets {
        if self.all {
            return SelectedTargets { github_actions: true, cargo: true };
        }

        if !self.github_actions && !self.cargo {
            return SelectedTargets { github_actions: true, cargo: false };
        }

        SelectedTargets { github_actions: self.github_actions, cargo: self.cargo }
    }
}

fn main() {
    // SAFETY: `normalize_inputs` mutates the process environment. This is the
    // first statement in `main`, so no other thread exists yet and nothing else
    // has read the environment.
    let args = unsafe { input_env::normalize_inputs(std::env::args_os()) };

    if let Err(error) = run(args) {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

/// Refuse the version pin inputs for a command that would ignore them, so that
/// nobody takes its success for a check of the pins.
fn refuse_unused_inputs(command: &Commands) -> Result<()> {
    let update = matches!(command, Commands::Update(_));
    let pins = update || matches!(command, Commands::Status(_));
    if let Commands::Pin(args) = command {
        ensure!(
            !args.targets.version_pins && args.targets.version_pins_file.is_none(),
            "`pin` does not check version pins; use `status` or `update`"
        );
    }
    // The action hands every input to every command, `version-pins` as `false`.
    for (input, used, commands) in [
        ("VERSION-PINS", pins, "`status` and `update`"),
        ("VERSION-PINS-FILE", pins, "`status` and `update`"),
        ("EXPECTED-UPDATE-DIGEST", update, "`update`"),
    ] {
        let set = std::env::var_os(format!("INPUT_{input}"))
            .is_some_and(|value| input != "VERSION-PINS" || value != "false");
        ensure!(used || !set, "the input {} is only for {commands}", input.to_ascii_lowercase());
    }
    Ok(())
}

fn run(args: Vec<OsString>) -> Result<()> {
    execute(Cli::parse_from(args))
}

fn execute(cli: Cli) -> Result<()> {
    refuse_unused_inputs(&cli.command)?;

    match cli.command {
        Commands::Pin(args) => run_pin(args, cli.github_api_base_url),
        Commands::Update(args) if args.only_version_pins()? => {
            version_pins_cli::update(args, cli.github_api_base_url, cli.crates_api_base_url)
        }
        Commands::Status(args) if args.targets.only_version_pins()? => {
            version_pins_cli::status(&args, cli.github_api_base_url, cli.crates_api_base_url)
        }
        Commands::Update(args) => {
            run_update(args, cli.github_api_base_url, cli.crates_api_base_url)
        }
        Commands::Status(args) => {
            run_status(args, cli.github_api_base_url, cli.crates_api_base_url)
        }
        Commands::Policy(args) => run_policy(args),
        Commands::Release(args) => run_release(args, cli.github_api_base_url),
    }
}

fn run_policy(args: PolicyArgs) -> Result<()> {
    let scanner = PolicyScanner::new();
    let report = scanner.scan(&PolicyOptions {
        repo_root: args.repo.repo,
        workflows_path: args.repo.workflows_path,
        check_scripts: args.check_scripts,
        check_policies: args.check_policies,
    })?;

    print_policy_report(&report);

    if args.fail_on_findings && report.has_findings() {
        anyhow::bail!(
            "workflow policy scan found {} script usages and {} policy violations",
            report.script_usages.len(),
            report.policy_violations.len()
        );
    }

    Ok(())
}

fn print_policy_report(report: &PolicyReport) {
    println!(
        "Scanned {} workflow files. Found {} script usages and {} policy violations.",
        report.workflow_files,
        report.script_usages.len(),
        report.policy_violations.len()
    );
    println!(
        "Script summary: bash={}, python={}",
        report.summary.bash_scripts, report.summary.python_scripts
    );
    println!(
        "Policy summary: high={}, medium={}, low={}",
        report.summary.high_violations,
        report.summary.medium_violations,
        report.summary.low_violations
    );

    if !report.script_usages.is_empty() {
        println!();
        println!("Script usages:");
        for usage in &report.script_usages {
            println!(
                "- {}:{} [{}] {}",
                usage.file.display(),
                usage.line_number,
                usage.script_type_label(),
                usage.command
            );
        }
    }

    if !report.policy_violations.is_empty() {
        println!();
        println!("Policy violations:");
        for violation in &report.policy_violations {
            println!(
                "- {}:{} [{}] {}: {}",
                violation.file.display(),
                violation.line_number,
                violation.severity_label(),
                violation.violation_type_label(),
                violation.description
            );
        }
    }
}

fn run_pin(args: PinArgs, github_api_base_url: Option<String>) -> Result<()> {
    let github = GitHubClient::new(
        github_api_base_url.unwrap_or_else(|| String::from("https://api.github.com")),
        args.repo.token,
    )?;
    let pinner = WorkflowPinner::new(github);
    let report = pinner.pin(&PinOptions {
        repo_root: args.repo.repo,
        workflows_path: args.repo.workflows_path,
        mode: if args.dry_run { PinMode::DryRun } else { PinMode::Apply },
    })?;

    if report.changes.is_empty() {
        println!(
            "No floating GitHub Actions references needed pinning. Scanned {} references across {} workflow files; {} were already pinned.",
            report.references_scanned, report.workflow_files, report.already_pinned
        );
        return Ok(());
    }

    if args.dry_run {
        println!(
            "Dry run: would pin {} action references across {} files.",
            report.changes.len(),
            report.changed_files()
        );
    } else {
        println!(
            "Pinned {} action references across {} files.",
            report.changes.len(),
            report.changed_files()
        );
    }

    for change in &report.changes {
        println!(
            "- {}:{} {}@{} -> {}",
            change.file.display(),
            change.line_number,
            change.action_slug,
            change.from_version,
            change.to_sha
        );
    }

    Ok(())
}

fn run_update(
    args: UpdateArgs,
    github_api_base_url: Option<String>,
    crates_api_base_url: Option<String>,
) -> Result<()> {
    let mut repo_args = args.repo;
    // The updates name files below the canonical root.
    repo_args.repo = repo_args.repo.canonicalize().with_context(|| {
        format!("failed to resolve repository root '{}'", repo_args.repo.display())
    })?;
    let github = GitHubClient::new(
        github_api_base_url.unwrap_or_else(|| String::from("https://api.github.com")),
        repo_args.token.clone(),
    )?;

    // Plan every update before the first write.
    let targets = args.targets.resolve();
    let action_report = if targets.github_actions {
        Some(WorkflowUpdater::new(github.clone()).update(&UpdateOptions {
            repo_root: repo_args.repo.clone(),
            workflows_path: repo_args.workflows_path.clone(),
            mode: UpdateMode::DryRun,
        })?)
    } else {
        None
    };
    let cargo_report = if targets.cargo {
        let crates_io = CratesIoClient::new(
            crates_api_base_url.unwrap_or_else(|| String::from("https://crates.io/api/v1")),
        )?;
        Some(CargoUpdater::new(crates_io).update(&CargoUpdateOptions {
            repo_root: repo_args.repo.clone(),
            mode: UpdateMode::DryRun,
        })?)
    } else {
        None
    };

    let mut plan = PlannedUpdates::default();
    if let Some(report) = &action_report {
        plan.changes.extend_from_slice(&report.changes);
        plan.files.extend_from_slice(&report.file_updates);
    }
    if let Some(report) = &cargo_report {
        plan.changes.extend_from_slice(&report.changes);
        plan.files.extend_from_slice(&report.file_updates);
        plan.manifests.clone_from(&report.file_updates);
    }

    if plan.changes.is_empty() {
        print_update_noop_summary(action_report.as_ref(), cargo_report.as_ref());
        return Ok(());
    }

    if repo_args.create_pr {
        propose_updates(plan, repo_args, args.dry_run, github)
    } else {
        apply_updates(&plan, &repo_args.repo, args.dry_run)
    }
}

#[derive(Debug, Default)]
struct PlannedUpdates {
    changes: Vec<UpdateChange>,
    files: Vec<FileUpdate>,
    /// The Cargo manifests among `files`.
    manifests: Vec<FileUpdate>,
}

fn apply_updates(plan: &PlannedUpdates, repo_root: &Path, dry_run: bool) -> Result<()> {
    let mut files = plan.files.clone();
    if !dry_run {
        files.extend(refresh_lockfiles(repo_root, &plan.manifests)?);
        write_file_updates(&files)?;
    }
    println!(
        "{} {} dependency updates across {} files.",
        if dry_run { "Would apply" } else { "Applied" },
        plan.changes.len(),
        count_changed_files(&files)
    );
    if dry_run && !plan.manifests.is_empty() {
        let lockfiles = find_lockfiles(repo_root)?;
        if !lockfiles.is_empty() {
            println!(
                "Not counted or checked: applying them also refreshes each of these that Cargo uses: {}.",
                names_of(&lockfiles)
            );
        }
    }
    print_update_changes(&plan.changes);
    Ok(())
}

fn propose_updates(
    mut plan: PlannedUpdates,
    repo_args: RepoArgs,
    dry_run: bool,
    github: GitHubClient,
) -> Result<()> {
    let lockfiles = plan_lockfiles(&repo_args.repo, &plan.manifests)?;
    plan.files.extend(lockfiles.updates.iter().cloned());
    if dry_run {
        warn_about_lockfiles(&lockfiles, None);
        println!(
            "Would create a pull request with {} dependency updates across {} files.",
            plan.changes.len(),
            count_changed_files(&plan.files)
        );
    } else {
        let result = publish_updates(&plan, &lockfiles, repo_args, github);
        warn_about_lockfiles(&lockfiles, result.as_ref().ok());
        let result = result?;
        println!(
            "Created pull request #{} on branch {}: {}",
            result.number, result.branch_name, result.url
        );
    }
    print_update_changes(&plan.changes);
    Ok(())
}

fn names_of(lockfiles: &[PathBuf]) -> String {
    let names = lockfiles.iter().map(|lockfile| format!("`{}`", lockfile.display()));
    names.collect::<Vec<_>>().join(", ")
}

fn publish_updates(
    plan: &PlannedUpdates,
    lockfiles: &LockfilePlan,
    repo_args: RepoArgs,
    github: GitHubClient,
) -> Result<PullRequestResult> {
    let (owner, repo) = resolve_remote_repository(&repo_args)?;
    let options = PullRequestOptions {
        repo_root: repo_args.repo,
        owner,
        repo,
        base_branch: repo_args.base_branch,
        branch_name: repo_args.branch_name,
        labels: parse_labels(&repo_args.labels),
        title: repo_args.title,
        commit_message: repo_args.commit_message,
        sources: lockfiles.sources.clone(),
    };
    let note = lockfile_note(lockfiles);
    let result = RemoteUpdatePublisher::new(github)
        .publish_with_note(&plan.files, &plan.changes, note.as_deref(), &lockfiles.base, &options)?
        .expect("remote publish returns a pull request result when changes exist");
    Ok(result)
}

/// The note in a pull request that does not update each lockfile. The output of Cargo can
/// name local paths and package sources, so it stays in the log.
fn lockfile_note(plan: &LockfilePlan) -> Option<String> {
    (!plan.stale.is_empty()).then(|| format!(
        "This pull request does not update {}. Builds with `--locked` can fail until you run `cargo update --workspace` next to each lockfile on this branch. The warning in the log of the run that opened it has the reason. If Cargo could not find a version, correct the version or the package source first.",
        names_of(&plan.stale)
    ))
}

/// Warn in the log about the lockfiles that a pull request does not update. Only one that
/// was `created` has a branch to correct that on, not a preview or a run that failed.
fn warn_about_lockfiles(plan: &LockfilePlan, created: Option<&PullRequestResult>) {
    if !plan.untracked.is_empty() {
        let pull_request = created.map_or_else(
            || String::from("The pull request would leave"),
            |created| format!("Pull request #{} leaves", created.number),
        );
        let names = names_of(&plan.untracked);
        println!("::warning::{pull_request} {names} out, because Git does not track it.");
    }
    if plan.stale.is_empty() {
        return;
    }
    let names = names_of(&plan.stale);
    let warning = created.map_or_else(
        || format!("The pull request would not update {names}, so builds with `--locked` could fail there."),
        |created| format!(
            "Pull request #{} does not update {names}. Builds with `--locked` can fail until you run `cargo update --workspace` next to each lockfile on branch {}.",
            created.number, created.branch_name
        ),
    );
    // A workflow command ends at the end of the line.
    let reason = plan.reason.split_whitespace().collect::<Vec<_>>().join(" ");
    println!("::warning::{warning} Reason: {reason}");
}

fn parse_labels(raw: &str) -> Vec<String> {
    raw.split(',').map(str::trim).filter(|label| !label.is_empty()).map(ToOwned::to_owned).collect()
}

fn resolve_remote_repository(args: &RepoArgs) -> Result<(String, String)> {
    resolve_repository(args.owner.as_deref(), args.repo_name.as_deref())
}

fn resolve_repository(owner: Option<&str>, repo_name: Option<&str>) -> Result<(String, String)> {
    match (owner.map(str::trim), repo_name.map(str::trim)) {
        (Some(owner), Some(repo_name)) if !owner.is_empty() && !repo_name.is_empty() => {
            return Ok((owner.to_owned(), repo_name.to_owned()));
        }
        _ => {}
    }

    if let Ok(repository) = std::env::var("GITHUB_REPOSITORY")
        && let Some((owner, repo_name)) = repository.split_once('/')
    {
        return Ok((owner.to_owned(), repo_name.to_owned()));
    }

    anyhow::bail!(
        "--owner and --repo-name (or the GITHUB_REPOSITORY environment variable) are required"
    )
}

fn run_status(
    args: StatusArgs,
    github_api_base_url: Option<String>,
    crates_api_base_url: Option<String>,
) -> Result<()> {
    let targets = args.targets.resolve();
    let printed_section = if targets.github_actions {
        let github = GitHubClient::new(
            github_api_base_url.unwrap_or_else(|| String::from("https://api.github.com")),
            args.repo.token.clone(),
        )?;
        let updater = WorkflowUpdater::new(github);
        let report = updater.update(&UpdateOptions {
            repo_root: args.repo.repo.clone(),
            workflows_path: args.repo.workflows_path.clone(),
            mode: UpdateMode::Status,
        })?;

        let updates_needed = report.entries.iter().filter(|entry| entry.update_needed).count();
        println!(
            "Scanned {} action references across {} workflow files. {} need changes.",
            report.references_scanned, report.workflow_files, updates_needed
        );

        for entry in &report.entries {
            println!(
                "- {}:{} {} current={} latest={} pinned={} status={}",
                entry.file.display(),
                entry.line_number,
                entry.action_slug,
                entry.current_version,
                entry.latest_version,
                entry.pinned,
                if entry.update_needed { "update-needed" } else { "current" }
            );
        }

        true
    } else {
        false
    };

    if targets.cargo {
        if printed_section {
            println!();
        }

        let crates_io = CratesIoClient::new(
            crates_api_base_url.unwrap_or_else(|| String::from("https://crates.io/api/v1")),
        )?;
        let updater = CargoUpdater::new(crates_io);
        let report = updater
            .update(&CargoUpdateOptions { repo_root: args.repo.repo, mode: UpdateMode::Status })?;

        let updates_needed = report.entries.iter().filter(|entry| entry.update_needed).count();
        println!(
            "Scanned {} cargo dependencies across {} manifests. {} need changes; {} are unmanaged.",
            report.dependencies_scanned,
            report.manifest_files,
            updates_needed,
            report.unmanaged_dependencies
        );

        for entry in &report.entries {
            let reason_suffix = entry
                .reason
                .as_deref()
                .map(|reason| format!(" reason={reason}"))
                .unwrap_or_default();
            println!(
                "- {} {} current={} latest={} managed={} status={}{}",
                entry.file.display(),
                entry.dependency_name,
                entry.current_requirement.as_deref().unwrap_or("n/a"),
                entry.latest_version.as_deref().unwrap_or("n/a"),
                entry.managed,
                cargo_status_label(entry),
                reason_suffix
            );
        }
    }

    Ok(())
}

const fn cargo_status_label(
    entry: &github_actions_maintainer::CargoDependencyEntry,
) -> &'static str {
    if !entry.managed {
        "unmanaged"
    } else if entry.update_needed {
        "update-needed"
    } else {
        "current"
    }
}

fn print_update_noop_summary(
    action_report: Option<&github_actions_maintainer::UpdateReport>,
    cargo_report: Option<&github_actions_maintainer::CargoUpdateReport>,
) {
    if let Some(report) = action_report {
        println!(
            "All scanned GitHub Actions are already current and pinned. Scanned {} references across {} workflow files.",
            report.references_scanned, report.workflow_files
        );
    }

    if let Some(report) = cargo_report {
        println!(
            "All managed cargo dependencies are already current. Scanned {} dependencies across {} manifests; {} unmanaged dependencies were skipped.",
            report.dependencies_scanned, report.manifest_files, report.unmanaged_dependencies
        );
    }
}

fn count_changed_files(file_updates: &[FileUpdate]) -> usize {
    let mut files = file_updates.iter().map(|update| update.file.as_path()).collect::<Vec<_>>();
    files.sort();
    files.dedup();
    files.len()
}

fn print_update_changes(changes: &[UpdateChange]) {
    for change in changes {
        match change.line_number {
            Some(line_number) => println!(
                "- {} {}:{} {} {} -> {}",
                change.kind.label(),
                change.file.display(),
                line_number,
                change.subject,
                change.from_version,
                change.to_version
            ),
            None => println!(
                "- {} {} {} {} -> {}",
                change.kind.label(),
                change.file.display(),
                change.subject,
                change.from_version,
                change.to_version
            ),
        }
    }
}

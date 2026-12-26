mod input_env;
mod release_cli;

// Tests live in a sibling file to keep this module readable; they remain
// `super::`-scoped unit tests.
#[cfg(test)]
#[path = "cli_tests.rs"]
mod cli_tests;

use std::{
    ffi::OsString,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result};
use clap::{Args, Parser, Subcommand};
use github_actions_maintainer::{
    AptClient, CargoUpdateOptions, CargoUpdater, CratesIoClient, FileUpdate, GitHubClient, PinMode,
    PinOptions, PolicyOptions, PolicyReport, PolicyScanner, PullRequestOptions,
    RemoteUpdatePublisher, UpdateChange, UpdateMode, UpdateOptions, VersionPinOptions,
    VersionPinReport, VersionPinUpdater, WorkflowPinner, WorkflowUpdater, apply_updates,
    update_digest,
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

    /// Fail unless the updates have this digest, which an earlier `update`
    /// printed. The base branch must also still hold the files in this checkout.
    #[arg(long, env = "INPUT_EXPECTED-UPDATE-DIGEST", default_value = "")]
    expected_update_digest: String,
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

    /// Include the versions declared in the version pins file. Not part of --all.
    #[arg(long = "version-pins", env = "INPUT_VERSION-PINS", default_value_t = false, num_args = 0..=1, default_missing_value = "true")]
    version_pins: bool,

    /// Version pin declarations, relative to the repository root.
    #[arg(
        long = "version-pins-file",
        env = "INPUT_VERSION-PINS-FILE",
        default_value = ".github/version-pins.toml"
    )]
    version_pins_file: PathBuf,

    #[arg(long, env = "GITHUB_OUTPUT", hide = true)]
    github_output: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy)]
struct SelectedTargets {
    github_actions: bool,
    cargo: bool,
    version_pins: bool,
}

impl TargetArgs {
    const fn resolve(&self) -> SelectedTargets {
        let version_pins = self.version_pins;
        if self.all {
            return SelectedTargets { github_actions: true, cargo: true, version_pins };
        }

        if !self.github_actions && !self.cargo && !version_pins {
            return SelectedTargets { github_actions: true, cargo: false, version_pins };
        }

        SelectedTargets { github_actions: self.github_actions, cargo: self.cargo, version_pins }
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

fn run(args: Vec<OsString>) -> Result<()> {
    let cli = Cli::parse_from(args);

    match cli.command {
        Commands::Pin(args) => run_pin(args, cli.github_api_base_url),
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
    // All targets have to name a file the same way to notice a shared one.
    let repo_root = resolve_repo_root(&repo_args.repo)?;
    repo_args.repo.clone_from(&repo_root);
    let token = repo_args.token.clone();
    let remote_mode = repo_args.create_pr;
    let targets = args.targets.resolve();
    // Nothing is written until all updates have been checked together.
    let update_mode = UpdateMode::DryRun;

    let action_report = if targets.github_actions {
        let github = GitHubClient::new(
            github_api_base_url.clone().unwrap_or_else(|| String::from("https://api.github.com")),
            token.clone(),
        )?;
        let updater = WorkflowUpdater::new(github);
        Some(updater.update(&UpdateOptions {
            repo_root: repo_root.clone(),
            workflows_path: repo_args.workflows_path.clone(),
            mode: update_mode,
        })?)
    } else {
        None
    };

    let cargo_report = if targets.cargo {
        let crates_io = CratesIoClient::new(
            crates_api_base_url.clone().unwrap_or_else(|| String::from("https://crates.io/api/v1")),
        )?;
        let updater = CargoUpdater::new(crates_io);
        Some(
            updater
                .update(&CargoUpdateOptions { repo_root: repo_root.clone(), mode: update_mode })?,
        )
    } else {
        None
    };

    let pins_report = targets
        .version_pins
        .then(|| {
            check_version_pins(
                &repo_root,
                &args.targets.version_pins_file,
                update_mode,
                token.clone(),
                github_api_base_url.clone(),
                crates_api_base_url,
            )
        })
        .transpose()?;
    // Valid updates still go out below. Whatever they do not settle fails the
    // run at the end, so a failed lookup never passes for a current pin.
    let unresolved_pins =
        pins_report.as_ref().map(VersionPinReport::unresolved_problems).unwrap_or_default();

    if let Some(report) = &pins_report {
        print_version_pins(report);
        write_pins_output(args.targets.github_output.as_deref(), report)?;
    }
    let (combined_changes, combined_file_updates) =
        combine_updates(action_report.as_ref(), cargo_report.as_ref(), pins_report.as_ref())?;
    ensure_expected_updates(
        &repo_root,
        &combined_file_updates,
        &args.expected_update_digest,
        args.targets.github_output.as_deref(),
    )?;

    // A pull request made without every answer would look complete.
    if remote_mode && pins_report.as_ref().is_some_and(|report| !report.failures.is_empty()) {
        println!("Nothing is published while a lookup fails.");
        return ensure_no_pin_problems(&unresolved_pins);
    }

    if combined_changes.is_empty() {
        print_update_noop_summary(
            action_report.as_ref(),
            cargo_report.as_ref(),
            pins_report.as_ref().filter(|_| unresolved_pins.is_empty()),
        );
        if remote_mode && !args.dry_run {
            ensure_no_open_proposal(remote_client(github_api_base_url, token)?, repo_args)?;
        }
        return ensure_no_pin_problems(&unresolved_pins);
    }

    if remote_mode {
        publish_update(
            remote_client(github_api_base_url, token)?,
            repo_args,
            &combined_file_updates,
            &combined_changes,
            !args.expected_update_digest.is_empty(),
            args.dry_run,
        )?;
        print_update_changes(&combined_changes);

        return ensure_no_pin_problems(&unresolved_pins);
    }

    let refresh = cargo_report.as_ref().is_some_and(|report| !report.file_updates.is_empty());
    update_checkout(
        &combined_file_updates,
        combined_changes.len(),
        refresh.then_some(repo_root.as_path()),
        args.dry_run,
    )?;
    print_update_changes(&combined_changes);

    ensure_no_pin_problems(&unresolved_pins)
}

fn resolve_repo_root(path: &Path) -> Result<PathBuf> {
    path.canonicalize()
        .with_context(|| format!("failed to resolve repository root '{}'", path.display()))
}

fn update_checkout(
    file_updates: &[FileUpdate],
    changes: usize,
    lockfile_root: Option<&Path>,
    dry_run: bool,
) -> Result<()> {
    if !dry_run {
        apply_updates(file_updates, lockfile_root)?;
    }
    println!(
        "{} {changes} dependency updates across {} files.",
        if dry_run { "Would apply" } else { "Applied" },
        count_changed_files(file_updates)
    );
    Ok(())
}

fn combine_updates(
    actions: Option<&github_actions_maintainer::UpdateReport>,
    cargo: Option<&github_actions_maintainer::CargoUpdateReport>,
    pins: Option<&VersionPinReport>,
) -> Result<(Vec<UpdateChange>, Vec<FileUpdate>)> {
    let mut changes = Vec::new();
    let mut file_updates = Vec::new();
    if let Some(report) = actions {
        changes.extend(report.changes.clone());
        file_updates.extend(report.file_updates.clone());
    }
    if let Some(report) = cargo {
        changes.extend(report.changes.clone());
        file_updates.extend(report.file_updates.clone());
    }
    if let Some(report) = pins {
        ensure_no_shared_files(&report.file_updates, &file_updates)?;
        changes.extend(report.changes.clone());
        file_updates.extend(report.file_updates.clone());
    }
    Ok((changes, file_updates))
}

fn remote_client(base_url: Option<String>, token: Option<String>) -> Result<GitHubClient> {
    GitHubClient::new(base_url.unwrap_or_else(|| String::from("https://api.github.com")), token)
}

fn pull_request_options(args: RepoArgs, require_checkout_base: bool) -> Result<PullRequestOptions> {
    let (owner, repo) = resolve_remote_repository(&args)?;
    Ok(PullRequestOptions {
        repo_root: args.repo,
        owner,
        repo,
        base_branch: args.base_branch,
        branch_name: args.branch_name,
        labels: parse_labels(&args.labels),
        title: args.title,
        commit_message: args.commit_message,
        require_checkout_base,
    })
}

/// Nothing is left to update, so an earlier proposal that is still open would
/// bring in a version that no longer qualifies.
fn ensure_no_open_proposal(github: GitHubClient, args: RepoArgs) -> Result<()> {
    // A generated branch name never matches an earlier run.
    if args.branch_name.as_deref().is_none_or(|name| name.trim().is_empty()) {
        return Ok(());
    }
    let options = pull_request_options(args, false)?;
    if let Some(url) = RemoteUpdatePublisher::new(github).open_proposal(&options)? {
        anyhow::bail!("nothing is left to update, but {url} is still open; review and close it");
    }
    Ok(())
}

fn publish_update(
    github: GitHubClient,
    args: RepoArgs,
    file_updates: &[FileUpdate],
    changes: &[UpdateChange],
    require_checkout_base: bool,
    dry_run: bool,
) -> Result<()> {
    if dry_run {
        println!(
            "Would create a pull request with {} dependency updates across {} files.",
            changes.len(),
            count_changed_files(file_updates)
        );
        return Ok(());
    }
    let options = pull_request_options(args, require_checkout_base)?;
    let result = RemoteUpdatePublisher::new(github)
        .publish(file_updates, changes, &options)?
        .expect("remote publish returns a pull request result when changes exist");

    println!(
        "Created pull request #{} on branch {}: {}",
        result.number, result.branch_name, result.url
    );
    Ok(())
}

/// Each updater rewrites a whole file from the checkout, so two rewrites of one
/// file would drop one of them.
fn ensure_no_shared_files(pins: &[FileUpdate], others: &[FileUpdate]) -> Result<()> {
    if let Some(clash) = pins.iter().find(|pin| others.iter().any(|other| other.file == pin.file)) {
        anyhow::bail!(
            "{} is updated both as a version pin and by another target; run them separately",
            clash.file.display()
        );
    }
    Ok(())
}

fn check_version_pins(
    repo_root: &Path,
    pins_file: &Path,
    mode: UpdateMode,
    token: Option<String>,
    github_api_base_url: Option<String>,
    crates_api_base_url: Option<String>,
) -> Result<VersionPinReport> {
    let github = GitHubClient::new(
        github_api_base_url.unwrap_or_else(|| String::from("https://api.github.com")),
        token,
    )?;
    let crates_io = CratesIoClient::new(
        crates_api_base_url.unwrap_or_else(|| String::from("https://crates.io/api/v1")),
    )?;
    VersionPinUpdater::new(github, crates_io, AptClient::new()?).update(&VersionPinOptions {
        repo_root: repo_root.to_path_buf(),
        pins_file: pins_file.to_path_buf(),
        mode,
    })
}

/// Tell a workflow that this binary really checked the pins. An older runtime
/// image ignores the `version-pins` input and leaves the output empty.
fn write_pins_output(path: Option<&Path>, report: &VersionPinReport) -> Result<()> {
    write_output(path, "version-pins-checked", &report.entries.len().to_string())
}

/// Print the digest of the updates and compare it with the expected one, so a
/// workflow can publish exactly what an earlier step verified.
fn ensure_expected_updates(
    repo_root: &Path,
    updates: &[FileUpdate],
    expected: &str,
    output: Option<&Path>,
) -> Result<()> {
    let digest = update_digest(repo_root, updates)?;
    println!("Update digest: {digest}");
    write_output(output, "update-digest", &digest)?;
    if !expected.is_empty() && expected != digest {
        anyhow::bail!("the updates differ from the expected digest {expected}; verify them again");
    }
    Ok(())
}

fn write_output(path: Option<&Path>, name: &str, value: &str) -> Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "{name}={value}"))
        .with_context(|| format!("failed to write {}", path.display()))
}

fn ensure_no_pin_problems(problems: &[String]) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "{} declared version pins need attention:\n- {}",
        problems.len(),
        problems.join("\n- ")
    )
}

fn print_version_pins(report: &VersionPinReport) {
    println!(
        "Checked {} declared version pins. {} need an update; {} could not be checked.",
        report.pins_declared,
        report.entries.iter().filter(|entry| entry.update_needed).count(),
        report.failures.len()
    );
    for entry in &report.entries {
        println!(
            "- {}:{} {} current={} latest={} status={}{}",
            entry.file.display(),
            entry.line_number,
            entry.name,
            entry.current_version,
            entry.latest_version,
            entry.status_label(),
            entry
                .newer_line
                .as_deref()
                .map(|version| format!(" newer-line={version}"))
                .unwrap_or_default()
        );
    }
    for failure in &report.failures {
        println!("- {} status=lookup-failed", failure.name);
    }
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
            github_api_base_url.clone().unwrap_or_else(|| String::from("https://api.github.com")),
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
            crates_api_base_url.clone().unwrap_or_else(|| String::from("https://crates.io/api/v1")),
        )?;
        let updater = CargoUpdater::new(crates_io);
        let report = updater.update(&CargoUpdateOptions {
            repo_root: args.repo.repo.clone(),
            mode: UpdateMode::Status,
        })?;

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

    if targets.version_pins {
        if printed_section || targets.cargo {
            println!();
        }
        let report = check_version_pins(
            &args.repo.repo,
            &args.targets.version_pins_file,
            UpdateMode::Status,
            args.repo.token,
            github_api_base_url,
            crates_api_base_url,
        )?;
        write_pins_output(args.targets.github_output.as_deref(), &report)?;
        print_version_pins(&report);
        ensure_no_pin_problems(&report.status_problems())?;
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
    current_pins: Option<&VersionPinReport>,
) {
    if let Some(report) = current_pins {
        println!("All {} declared version pins are already current.", report.pins_declared);
    }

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

//! `status` and `update` for declared version pins.

use std::{
    fs::OpenOptions,
    io::Write as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail, ensure};
use github_actions_maintainer::{
    AptClient, CratesIoClient, GitHubClient, PullRequestOptions, RemoteUpdatePublisher,
    VersionPinOptions, VersionPinReport, VersionPinUpdater,
};

use crate::{
    RepoArgs, StatusArgs, TargetArgs, UpdateArgs, parse_labels, print_update_changes,
    resolve_remote_repository,
};

pub fn status(
    args: &StatusArgs,
    github_api_base_url: Option<String>,
    crates_api_base_url: Option<String>,
) -> Result<()> {
    let github = github_client(&args.repo, github_api_base_url)?;
    let report = check(&args.repo, &args.targets, github, crates_api_base_url)?;
    ensure_no_problems(&report.status_problems())
}

pub fn update(
    args: UpdateArgs,
    github_api_base_url: Option<String>,
    crates_api_base_url: Option<String>,
) -> Result<()> {
    let github = github_client(&args.repo, github_api_base_url)?;
    let report = check(&args.repo, &args.targets, github.clone(), crates_api_base_url)?;
    ensure_expected_updates(
        &report.update_digest(&args.repo.repo)?,
        args.expected_update_digest.as_deref(),
        args.targets.github_output.as_deref(),
    )?;

    if args.dry_run {
        println!("Dry run: nothing is written.");
    } else if !args.repo.create_pr {
        report.apply()?;
    } else if report.failures.is_empty() {
        propose(github, args.repo, &report)?;
    } else {
        // A pull request made without every answer would look complete.
        println!("Nothing is published while a lookup fails.");
    }
    print_update_changes(&report.changes);
    // Whatever the updates do not settle fails the run, so a failed lookup
    // never passes for a current pin.
    ensure_no_problems(&report.unresolved_problems())
}

fn github_client(repo: &RepoArgs, base_url: Option<String>) -> Result<GitHubClient> {
    let base_url = base_url.unwrap_or_else(|| String::from("https://api.github.com"));
    GitHubClient::new(base_url, repo.token.clone())
}

fn check(
    repo: &RepoArgs,
    targets: &TargetArgs,
    github: GitHubClient,
    crates_api_base_url: Option<String>,
) -> Result<VersionPinReport> {
    let crates_io = CratesIoClient::new(
        crates_api_base_url.unwrap_or_else(|| String::from("https://crates.io/api/v1")),
    )?;
    let updater = VersionPinUpdater::new(github, crates_io, AptClient::new()?);
    let report = updater.check(&VersionPinOptions {
        repo_root: repo.repo.clone(),
        pins_file: targets
            .version_pins_file
            .clone()
            .unwrap_or_else(|| PathBuf::from(".github/version-pins.toml")),
    })?;
    print_report(&report);
    // An older runtime image ignores the `version-pins` input and leaves this
    // output empty.
    write_output(
        targets.github_output.as_deref(),
        "version-pins-checked",
        &report.entries.len().to_string(),
    )?;
    Ok(report)
}

fn propose(github: GitHubClient, repo: RepoArgs, report: &VersionPinReport) -> Result<()> {
    let named = repo.branch_name.as_deref().is_some_and(|name| !name.trim().is_empty());
    if report.changes.is_empty() && !named {
        return Ok(());
    }
    let (owner, name) = resolve_remote_repository(&repo)?;
    let options = PullRequestOptions {
        repo_root: repo.repo,
        owner,
        repo: name,
        base_branch: repo.base_branch,
        branch_name: repo.branch_name,
        labels: parse_labels(&repo.labels),
        title: repo.title,
        commit_message: repo.commit_message,
        sources: report.sources.clone(),
    };
    let publisher = RemoteUpdatePublisher::new(github);
    // Also without updates: an earlier proposal may be open for a version that
    // was withdrawn, and a leftover branch would block the next update.
    publisher.ensure_unused_branch(&options)?;
    if let Some(result) = publisher.publish(&report.file_updates, &report.changes, &options)? {
        println!(
            "Created pull request #{} on branch {}: {}",
            result.number, result.branch_name, result.url
        );
    }
    Ok(())
}

/// Print the digest of the updates and compare it with the expected one, so a
/// workflow can publish exactly what an earlier step verified.
pub fn ensure_expected_updates(
    digest: &str,
    expected: Option<&str>,
    output: Option<&Path>,
) -> Result<()> {
    println!("Update digest: {digest}");
    write_output(output, "update-digest", digest)?;
    if let Some(expected) = expected {
        ensure!(
            expected == digest,
            "the updates differ from the expected digest {expected}; verify them again"
        );
    }
    Ok(())
}

fn write_output(path: Option<&Path>, name: &str, value: &str) -> Result<()> {
    let Some(path) = path else {
        return Ok(());
    };
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| writeln!(file, "{name}={value}"))
        .with_context(|| format!("failed to write {}", path.display()))
}

fn ensure_no_problems(problems: &[String]) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    bail!("{} declared version pins need attention:\n- {}", problems.len(), problems.join("\n- "))
}

fn print_report(report: &VersionPinReport) {
    println!(
        "Checked {} declared version pins. {} need an update; {} could not be checked.",
        report.pins_declared,
        report.entries.iter().filter(|entry| entry.update_needed).count(),
        report.failures.len()
    );
    for entry in &report.entries {
        let newer_line = entry.newer_line.as_deref();
        println!(
            "- {}:{} {} current={} latest={} status={}{}",
            entry.file.display(),
            entry.line_number,
            entry.name,
            entry.current_version,
            entry.latest_version,
            entry.status_label(),
            newer_line.map(|version| format!(" newer-line={version}")).unwrap_or_default()
        );
    }
    for failure in &report.failures {
        println!("- {} status=lookup-failed", failure.name);
    }
}

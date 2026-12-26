//! Resolution tests for the container action's `INPUT_*` environment
//! variables: explicit flags beat the environment, non-empty `INPUT_*` beats
//! the legacy variables, and empty values fall through to the per-subcommand
//! clap defaults.
//!
//! Every test here mutates the process environment, so all of them run through
//! `with_env`, which serializes on a shared lock and restores the environment.

use std::{ffi::OsString, path::PathBuf};

use clap::Parser as _;

use super::{
    Cli, Commands, RepoArgs, TargetArgs, input_env, release_cli::PhaseArg,
    release_cli::ReleaseArgs, release_cli::TagStyleArg,
};
use crate::input_env::testing::with_env;

#[path = "cli_release_draft_tests.rs"]
mod draft_release;

/// Runs the real startup pipeline: normalize the environment and command line,
/// then parse.
fn parse(args: &[&str]) -> Cli {
    // SAFETY: callers run inside `with_env`, which holds the environment lock,
    // so no other test thread reads or writes the environment concurrently.
    let args = unsafe { input_env::normalize_inputs(args.iter().copied().map(OsString::from)) };
    Cli::parse_from(args)
}

fn repo_args(cli: Cli) -> RepoArgs {
    match cli.command {
        Commands::Pin(args) => args.repo,
        Commands::Update(args) => args.repo,
        Commands::Status(args) => args.repo,
        Commands::Policy(args) => args.repo,
        Commands::Release(_) => panic!("expected a maintainer subcommand"),
    }
}

fn target_args(cli: Cli) -> TargetArgs {
    match cli.command {
        Commands::Pin(args) => args.targets,
        Commands::Update(args) => args.targets,
        Commands::Status(args) => args.targets,
        Commands::Policy(_) | Commands::Release(_) => {
            panic!("expected a subcommand with dependency targets")
        }
    }
}

fn release_args(cli: Cli) -> ReleaseArgs {
    match cli.command {
        Commands::Release(args) => args,
        _ => panic!("expected the release subcommand"),
    }
}

fn update_dry_run(cli: Cli) -> bool {
    match cli.command {
        Commands::Update(args) => args.dry_run,
        _ => panic!("expected the update subcommand"),
    }
}

fn policy_args(cli: Cli) -> super::PolicyArgs {
    match cli.command {
        Commands::Policy(args) => args,
        _ => panic!("expected the policy subcommand"),
    }
}

#[test]
fn policy_scan_toggles_default_on_and_fail_on_findings_defaults_off() {
    with_env(&[], || {
        let args = policy_args(parse(&["bin", "policy"]));

        assert!(args.check_scripts);
        assert!(args.check_policies);
        assert!(!args.fail_on_findings);
    });
}

#[test]
fn policy_scan_toggles_resolve_from_input_env() {
    with_env(
        &[
            ("INPUT_CHECK-SCRIPTS", "false"),
            ("INPUT_CHECK-POLICIES", "false"),
            ("INPUT_FAIL-ON-FINDINGS", "true"),
        ],
        || {
            let args = policy_args(parse(&["bin", "policy"]));

            assert!(!args.check_scripts);
            assert!(!args.check_policies);
            assert!(args.fail_on_findings);
        },
    );
}

#[test]
fn explicit_policy_flags_beat_input_env() {
    with_env(&[("INPUT_FAIL-ON-FINDINGS", "false")], || {
        let args = policy_args(parse(&["bin", "policy", "--fail-on-findings", "true"]));

        assert!(args.fail_on_findings);
    });
}

#[test]
fn input_env_resolves_options_the_action_no_longer_passes_as_flags() {
    with_env(
        &[
            ("INPUT_REPO", "/checkout"),
            ("INPUT_WORKFLOWS-PATH", ".github/flows"),
            ("INPUT_BRANCH-NAME", "automation/deps"),
            ("INPUT_LABELS", "deps,security"),
            ("INPUT_TITLE", "Refresh pinned actions"),
            ("INPUT_BASE-BRANCH", "dev"),
        ],
        || {
            let args = repo_args(parse(&["bin", "update"]));

            assert_eq!(args.repo, PathBuf::from("/checkout"));
            assert_eq!(args.workflows_path, PathBuf::from(".github/flows"));
            assert_eq!(args.branch_name.as_deref(), Some("automation/deps"));
            assert_eq!(args.labels, "deps,security");
            assert_eq!(args.title, "Refresh pinned actions");
            assert_eq!(args.base_branch.as_deref(), Some("dev"));
        },
    );
}

#[test]
fn explicit_flag_beats_input_env() {
    with_env(&[("INPUT_TITLE", "from environment"), ("INPUT_TOKEN", "ghp_env")], || {
        let args =
            repo_args(parse(&["bin", "update", "--title", "from flag", "--token", "ghp_flag"]));

        assert_eq!(args.title, "from flag");
        assert_eq!(args.token.as_deref(), Some("ghp_flag"));
    });
}

#[test]
fn input_env_wins_over_legacy_env() {
    with_env(
        &[
            ("INPUT_TOKEN", "ghp_input"),
            ("GITHUB_TOKEN", "ghp_legacy"),
            ("INPUT_OWNER", "threatflux"),
            ("OWNER", "legacy-owner"),
            ("INPUT_REPO-NAME", "github_actions"),
            ("REPO_NAME", "legacy-repo"),
        ],
        || {
            let args = repo_args(parse(&["bin", "status"]));

            assert_eq!(args.token.as_deref(), Some("ghp_input"));
            assert_eq!(args.owner.as_deref(), Some("threatflux"));
            assert_eq!(args.repo_name.as_deref(), Some("github_actions"));
        },
    );
}

#[test]
fn legacy_env_still_resolves_token_owner_and_repo_name() {
    with_env(
        &[("GITHUB_TOKEN", "ghp_legacy"), ("OWNER", "threatflux"), ("REPO_NAME", "github_actions")],
        || {
            let args = repo_args(parse(&["bin", "update"]));
            assert_eq!(args.token.as_deref(), Some("ghp_legacy"));
            assert_eq!(args.owner.as_deref(), Some("threatflux"));
            assert_eq!(args.repo_name.as_deref(), Some("github_actions"));

            let args = release_args(parse(&["bin", "release"]));
            assert_eq!(args.token.as_deref(), Some("ghp_legacy"));
            assert_eq!(args.owner.as_deref(), Some("threatflux"));
            assert_eq!(args.repo_name.as_deref(), Some("github_actions"));
        },
    );
}

#[test]
fn empty_input_env_falls_through_to_the_legacy_env() {
    with_env(&[("INPUT_TOKEN", "   "), ("GITHUB_TOKEN", "ghp_legacy")], || {
        let args = repo_args(parse(&["bin", "pin"]));
        assert_eq!(args.token.as_deref(), Some("ghp_legacy"));
    });
}

#[test]
fn empty_input_env_falls_through_to_the_subcommand_default() {
    with_env(
        &[
            ("INPUT_REPO", ""),
            ("INPUT_WORKFLOWS-PATH", ""),
            ("INPUT_LABELS", "  "),
            ("INPUT_TITLE", ""),
            ("INPUT_TAG-PREFIX", ""),
            ("INPUT_RELEASE-BRANCH", ""),
            ("INPUT_NOTES-FILE", ""),
        ],
        || {
            let args = repo_args(parse(&["bin", "update"]));
            assert_eq!(args.repo, PathBuf::from("."));
            assert_eq!(args.workflows_path, PathBuf::from(".github/workflows"));
            assert_eq!(args.labels, "dependencies");
            assert_eq!(args.title, "Update dependencies");

            let args = release_args(parse(&["bin", "release"]));
            assert_eq!(args.repo, PathBuf::from("."));
            assert_eq!(args.tag_prefix, "v");
            assert_eq!(args.release_branch, "automation/release");
            assert_eq!(args.notes_file, PathBuf::from("release_notes.md"));
        },
    );
}

#[test]
fn empty_input_env_leaves_optional_values_unset() {
    with_env(
        &[
            ("INPUT_TOKEN", ""),
            ("INPUT_OWNER", " "),
            ("INPUT_REPO-NAME", ""),
            ("INPUT_BASE-BRANCH", ""),
            ("INPUT_BRANCH-NAME", "\t"),
        ],
        || {
            let args = repo_args(parse(&["bin", "update"]));
            assert_eq!(args.token, None);
            assert_eq!(args.owner, None);
            assert_eq!(args.repo_name, None);
            assert_eq!(args.base_branch, None);
            assert_eq!(args.branch_name, None);
        },
    );
}

#[test]
fn commit_message_defaults_stay_per_subcommand() {
    with_env(&[("INPUT_COMMIT-MESSAGE", "")], || {
        assert_eq!(repo_args(parse(&["bin", "update"])).commit_message, "Update dependencies");
        assert_eq!(
            release_args(parse(&["bin", "release"])).commit_message,
            "chore: release v{version}"
        );
    });
}

#[test]
fn release_parses_without_extra_files() {
    // Regression: an empty `default_value` combined with `value_delimiter`
    // made clap reject every `release` parse, not just ones passing the flag.
    with_env(&[], || {
        assert_eq!(release_args(parse(&["bin", "release"])).extra_files, [] as [PathBuf; 0]);
    });
}

#[test]
fn release_extra_files_resolve_from_input_env() {
    with_env(&[("INPUT_EXTRA-FILES", "runtime/Dockerfile,release/Dockerfile")], || {
        assert_eq!(
            release_args(parse(&["bin", "release"])).extra_files,
            vec![PathBuf::from("runtime/Dockerfile"), PathBuf::from("release/Dockerfile")]
        );
    });
}

#[test]
fn empty_extra_files_input_env_yields_no_files() {
    with_env(&[("INPUT_EXTRA-FILES", "")], || {
        assert_eq!(release_args(parse(&["bin", "release"])).extra_files, [] as [PathBuf; 0]);
    });
}

#[test]
fn release_phase_defaults_to_a_single_run() {
    with_env(&[], || {
        assert_eq!(release_args(parse(&["bin", "release"])).phase, PhaseArg::All);
    });
}

#[test]
fn release_phase_resolves_from_input_env() {
    with_env(&[("INPUT_PHASE", "bump")], || {
        assert_eq!(release_args(parse(&["bin", "release"])).phase, PhaseArg::Bump);
    });
    with_env(&[("INPUT_PHASE", "tag")], || {
        assert_eq!(release_args(parse(&["bin", "release"])).phase, PhaseArg::Tag);
    });
}

#[test]
fn empty_phase_input_env_still_releases_in_one_run() {
    // action.yml passes every optional input as an empty string when unset, so
    // an unset phase must not turn into a partial release.
    with_env(&[("INPUT_PHASE", "")], || {
        assert_eq!(release_args(parse(&["bin", "release"])).phase, PhaseArg::All);
    });
}

#[test]
fn commit_message_input_env_overrides_both_subcommand_defaults() {
    with_env(&[("INPUT_COMMIT-MESSAGE", "chore: sync deps")], || {
        assert_eq!(repo_args(parse(&["bin", "update"])).commit_message, "chore: sync deps");
        assert_eq!(release_args(parse(&["bin", "release"])).commit_message, "chore: sync deps");
    });
}

#[test]
fn boolean_flags_parse_from_input_env() {
    with_env(
        &[
            ("INPUT_DRY-RUN", "true"),
            ("INPUT_CREATE-PR", "true"),
            ("INPUT_GITHUB-ACTIONS", "true"),
            ("INPUT_CARGO", "false"),
            ("INPUT_ALL", "true"),
        ],
        || {
            assert!(update_dry_run(parse(&["bin", "update"])));
            assert!(repo_args(parse(&["bin", "update"])).create_pr);

            let targets = target_args(parse(&["bin", "status"]));
            assert!(targets.github_actions);
            assert!(!targets.cargo);
            assert!(targets.all);
        },
    );
}

#[test]
fn boolean_flags_read_false_from_input_env() {
    with_env(&[("INPUT_DRY-RUN", "false"), ("INPUT_CREATE-PR", "false")], || {
        assert!(!update_dry_run(parse(&["bin", "update"])));
        assert!(!repo_args(parse(&["bin", "update"])).create_pr);
    });
}

#[test]
fn boolean_flag_on_the_command_line_beats_input_env() {
    with_env(&[("INPUT_DRY-RUN", "true")], || {
        assert!(!update_dry_run(parse(&["bin", "update", "--dry-run", "false"])));
    });
}

#[test]
fn release_only_options_resolve_from_hyphenated_input_env() {
    with_env(
        &[
            ("INPUT_BUMP", "minor"),
            ("INPUT_PRE-V1-BREAKING-MINOR", "true"),
            ("INPUT_TAG-PREFIX", "release-"),
            ("INPUT_TAG-STYLE", "lightweight"),
            ("INPUT_UPDATE-MAJOR-ALIAS", "true"),
            ("INPUT_NOTES-FILE", "notes/out.md"),
            ("INPUT_RELEASE-BRANCH", "automation/release/next"),
            ("INPUT_CREATE-PR", "true"),
        ],
        || {
            let args = release_args(parse(&["bin", "release"]));

            assert_eq!(args.bump, super::release_cli::BumpArg::Minor);
            assert!(args.pre_v1_breaking_minor);
            assert_eq!(args.tag_prefix, "release-");
            assert_eq!(args.tag_style, TagStyleArg::Lightweight);
            assert!(args.update_major_alias);
            assert_eq!(args.notes_file, PathBuf::from("notes/out.md"));
            assert_eq!(args.release_branch, "automation/release/next");
            assert!(args.create_pr);
        },
    );
}

#[test]
fn empty_command_line_values_are_unset_in_every_subcommand() {
    with_env(&[], || {
        for command in ["pin", "update", "status"] {
            let args = repo_args(parse(&[
                "bin",
                command,
                "--token",
                "",
                "--owner",
                "  ",
                "--repo-name=",
                "--base-branch",
                "",
                "--branch-name",
                "",
            ]));

            assert_eq!(args.token, None, "{command}");
            assert_eq!(args.owner, None, "{command}");
            assert_eq!(args.repo_name, None, "{command}");
            assert_eq!(args.base_branch, None, "{command}");
            assert_eq!(args.branch_name, None, "{command}");
        }

        let args = release_args(parse(&[
            "bin",
            "release",
            "--token",
            "",
            "--owner",
            "  ",
            "--repo-name=",
            "--base-branch",
            "",
        ]));

        assert_eq!(args.token, None);
        assert_eq!(args.owner, None);
        assert_eq!(args.repo_name, None);
        assert_eq!(args.base_branch, None);
    });
}

#[test]
fn empty_command_line_values_fall_through_to_input_env() {
    with_env(&[("INPUT_OWNER", "threatflux"), ("INPUT_TITLE", "from environment")], || {
        let args = repo_args(parse(&["bin", "update", "--owner", "", "--title", ""]));

        assert_eq!(args.owner.as_deref(), Some("threatflux"));
        assert_eq!(args.title, "from environment");
    });
}

#[test]
fn release_expected_head_resolves_from_action_input_and_explicit_flag_wins() {
    with_env(&[("INPUT_EXPECTED-HEAD", "validatedsha")], || {
        assert_eq!(
            release_args(parse(&["bin", "release"])).expected_head.as_deref(),
            Some("validatedsha")
        );
        assert_eq!(
            release_args(parse(&["bin", "release", "--expected-head", "explicitsha"]))
                .expected_head
                .as_deref(),
            Some("explicitsha")
        );
    });
}

#[test]
fn release_expected_head_remains_optional_for_manual_calls_and_empty_action_inputs() {
    with_env(&[], || {
        assert_eq!(release_args(parse(&["bin", "release"])).expected_head, None);
    });
    with_env(&[("INPUT_EXPECTED-HEAD", "  ")], || {
        assert_eq!(release_args(parse(&["bin", "release"])).expected_head, None);
    });
}

#[test]
fn release_analysis_sha_resolves_from_action_input_and_explicit_flag_wins() {
    let source = "a".repeat(40);
    with_env(&[("INPUT_ANALYSIS-SHA", &source)], || {
        assert_eq!(
            release_args(parse(&["bin", "release", "--dry-run"])).analysis_sha.as_deref(),
            Some(source.as_str())
        );
        assert_eq!(
            release_args(parse(&["bin", "release", "--dry-run", "--analysis-sha", "explicitsha"]))
                .analysis_sha
                .as_deref(),
            Some("explicitsha")
        );
    });
}

#[test]
fn analysis_sha_cannot_disable_the_real_release_guard_or_write_outputs() {
    for (dry_run, expected) in [(false, None), (true, Some("validatedsha"))] {
        with_env(&[], || {
            let repo = tempfile::tempdir().expect("tempdir");
            let mut server = mockito::Server::new();
            let no_request = server.mock("GET", mockito::Matcher::Any).expect(0).create();
            let mut args = mock_release_args(repo.path());
            args.analysis_sha = Some("a".repeat(40));
            args.expected_head = expected.map(str::to_owned);
            args.dry_run = dry_run;
            let error = super::release_cli::run_release(args, Some(server.url()))
                .expect_err("invalid preview inputs");
            assert!(error.to_string().contains("requires --dry-run"));
            no_request.assert();
            drop(server);
            assert!(!repo.path().join("outputs").exists());
            assert!(!repo.path().join("notes.md").exists());
        });
    }
}

/// Parse the same release invocation for mock publishers, deliberately
/// bypassing main's `INPUT_*` cleanup to exercise `run_release`'s own boundary.
fn mock_release_args(repo_root: &std::path::Path) -> ReleaseArgs {
    let mut args = release_args(Cli::parse_from([
        "bin",
        "release",
        "--owner",
        "acme",
        "--repo-name",
        "demo",
        "--base-branch",
        "main",
        "--token",
        "ghp_testtoken",
    ]));
    args.repo = repo_root.to_path_buf();
    args.notes_file = repo_root.join("notes.md");
    args.github_output = Some(repo_root.join("outputs"));
    args
}

#[test]
fn action_expected_head_reaches_the_publisher_before_any_output_write() {
    with_env(&[("INPUT_EXPECTED-HEAD", "validatedsha")], || {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let mut server = mockito::Server::new();
        let head = server
            .mock("GET", "/repos/acme/demo/git/ref/heads/main")
            .with_status(200)
            .with_body(r#"{"object":{"sha":"advancedsha"}}"#)
            .create();
        let no_mutation = server.mock("POST", mockito::Matcher::Any).expect(0).create();
        let args = mock_release_args(temp_dir.path());

        let error = super::release_cli::run_release(args, Some(server.url()))
            .expect_err("action must reject an unvalidated head");

        head.assert();
        no_mutation.assert();
        drop(server);
        assert!(error.to_string().contains("does not match expected head validatedsha"));
        assert!(!temp_dir.path().join("notes.md").exists());
        assert!(!temp_dir.path().join("outputs").exists());
    });
}

#[test]
fn empty_action_expected_head_allows_read_only_release_analysis_without_startup_normalization() {
    for expected in ["", "  "] {
        with_env(&[("INPUT_EXPECTED-HEAD", expected)], || {
            let temp_dir = tempfile::tempdir().expect("tempdir");
            std::fs::write(
                temp_dir.path().join("Cargo.toml"),
                "[package]\nname = \"demo\"\nversion = \"0.2.3\"\n",
            )
            .expect("write manifest");
            let mut server = mockito::Server::new();
            let head = server
                .mock("GET", "/repos/acme/demo/git/ref/heads/main")
                .with_status(200)
                .with_body(r#"{"object":{"sha":"basecommitsha"}}"#)
                .create();
            let tags = server
                .mock("GET", "/repos/acme/demo/tags?per_page=100&page=1")
                .with_status(200)
                .with_body(r#"[{"name":"v0.2.3","commit":{"sha":"tagsha"}}]"#)
                .create();
            let compare = server
                .mock("GET", "/repos/acme/demo/compare/v0.2.3...basecommitsha?per_page=100&page=1")
                .with_status(200)
                .with_body(r#"{"total_commits":1,"commits":[{"sha":"chore","commit":{"message":"chore: tidy"},"parents":[{}]}]}"#)
                .create();
            let no_mutation = server.mock("POST", mockito::Matcher::Any).expect(0).create();
            let mut args = mock_release_args(temp_dir.path());
            assert_eq!(args.expected_head.as_deref(), Some(expected));
            args.dry_run = true;

            super::release_cli::run_release(args, Some(server.url()))
                .expect("read-only release analysis");

            for mock in [head, tags, compare, no_mutation] {
                mock.assert();
            }
            drop(server);
            let output =
                std::fs::read_to_string(temp_dir.path().join("outputs")).expect("release outputs");
            assert!(output.contains("released=false"));
        });
    }
}

#[test]
fn version_pins_are_selected_alone_and_never_by_all() {
    let targets = |args: &[&str]| match parse(args).command {
        Commands::Status(args) => (args.targets.resolve(), args.targets.version_pins_file),
        _ => panic!("expected the status subcommand"),
    };
    with_env(&[], || {
        let (selected, file) = targets(&["bin", "status", "--version-pins"]);
        assert!(selected.version_pins && !selected.github_actions && !selected.cargo);
        assert_eq!(file, PathBuf::from(".github/version-pins.toml"));
        assert!(!targets(&["bin", "status", "--all"]).0.version_pins);
        assert!(targets(&["bin", "status"]).0.github_actions);
    });
    with_env(&[("INPUT_VERSION-PINS", "true"), ("INPUT_VERSION-PINS-FILE", "pins.toml")], || {
        let (selected, file) = targets(&["bin", "status"]);
        assert!(selected.version_pins);
        assert_eq!(file, PathBuf::from("pins.toml"));
    });
}

#[test]
fn version_pins_output_reports_only_completed_lookups() {
    let output = tempfile::NamedTempFile::new().expect("output file");
    let report = github_actions_maintainer::VersionPinReport {
        pins_declared: 3,
        entries: Vec::new(),
        failures: Vec::new(),
        changes: Vec::new(),
        file_updates: Vec::new(),
    };
    super::write_pins_output(Some(output.path()), &report).expect("write output");
    assert_eq!(
        std::fs::read_to_string(output.path()).expect("read output"),
        "version-pins-checked=0\n"
    );
}

#[test]
fn updates_must_match_the_expected_digest() {
    let output = tempfile::NamedTempFile::new().expect("output file");
    let updates = [github_actions_maintainer::FileUpdate {
        file: "/work/tools.env".into(),
        updated_content: String::from("DEMO_VERSION=1.1.0\n"),
    }];
    let check = |updates: &[github_actions_maintainer::FileUpdate], expected: &str| {
        super::ensure_expected_updates("/work".as_ref(), updates, expected, Some(output.path()))
    };
    check(&updates, "").expect("no expectation");
    let written = std::fs::read_to_string(output.path()).expect("read output");
    let digest = written.trim().strip_prefix("update-digest=").expect("digest output");

    check(&updates, digest).expect("same updates");
    let mut newer = updates;
    newer[0].updated_content = String::from("DEMO_VERSION=1.1.1\n");
    check(&newer, digest).expect_err("another version came out in between");
    check(&[], digest).expect_err("nothing to update any more");
}

#[allow(clippy::significant_drop_tightening)]
#[test]
fn a_rejected_update_leaves_the_checkout_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let workflow = dir.path().join(".github/workflows/ci.yml");
    std::fs::create_dir_all(workflow.parent().expect("directory")).expect("directory");
    let before = "env:\n  DEMO_VERSION: 1.0.0\n";
    std::fs::write(&workflow, before).expect("workflow");
    std::fs::write(
        dir.path().join(".github/version-pins.toml"),
        r#"schema = 1
[[pin]]
name = "demo"
file = ".github/workflows/ci.yml"
pattern = 'DEMO_VERSION: (?P<version>\S+)'
source = { type = "github-releases", repository = "acme/demo" }
"#,
    )
    .expect("pins");
    let mut server = mockito::Server::new();
    let _releases = server
        .mock("GET", "/repos/acme/demo/releases")
        .match_query(mockito::Matcher::Any)
        .with_body(r#"[{"tag_name":"v1.1.0","draft":false,"prerelease":false}]"#)
        .create();
    let update = |extra: &[&str]| {
        let root = dir.path().to_str().expect("path");
        let arguments = [&["bin", "update", "--version-pins", "--repo", root], extra].concat();
        with_env(&[], || {
            let Commands::Update(args) = parse(&arguments).command else {
                panic!("expected the update command");
            };
            super::run_update(args, Some(server.url()), None)
        })
    };

    update(&["--expected-update-digest", "1234"]).expect_err("unexpected updates");
    assert_eq!(std::fs::read_to_string(&workflow).expect("read"), before);
    update(&[]).expect("update");
    assert_eq!(std::fs::read_to_string(&workflow).expect("read"), before.replace("1.0.0", "1.1.0"));
}

#[test]
#[allow(clippy::significant_drop_tightening)]
fn a_file_shared_by_two_targets_is_found_with_an_unresolved_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join(".github")).expect("directory");
    let manifest = dir.path().join("Cargo.toml");
    let before = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\nleft = \"1.0.0\"\n\n[package.metadata]\ntool = \"1.0.0\"\n";
    std::fs::write(&manifest, before).expect("manifest");
    std::fs::write(
        dir.path().join(".github/version-pins.toml"),
        r#"schema = 1
[[pin]]
name = "tool"
file = "Cargo.toml"
key = "tool"
source = { type = "crates-io", crate = "left" }
"#,
    )
    .expect("pins");
    let mut server = mockito::Server::new();
    let _crate = server
        .mock("GET", "/crates/left")
        .with_body(
            r#"{"crate":{"max_version":"1.1.0","max_stable_version":"1.1.0"},"versions":[{"num":"1.1.0","yanked":false}]}"#,
        )
        .create();
    let root = dir.path().join(".github/..");
    let arguments =
        ["bin", "update", "--cargo", "--version-pins", "--repo", root.to_str().expect("path")];
    let error = with_env(&[], || {
        let Commands::Update(args) = parse(&arguments).command else {
            panic!("expected the update command");
        };
        super::run_update(args, None, Some(server.url())).expect_err("shared file")
    });

    assert!(error.to_string().contains("run them separately"), "{error:#}");
    assert_eq!(std::fs::read_to_string(&manifest).expect("read"), before);
}

const TWO_PINS: &str = r#"schema = 1
[[pin]]
name = "demo"
file = "tools.env"
key = "DEMO_VERSION"
source = { type = "github-releases", repository = "acme/tool" }
[[pin]]
name = "other"
file = "tools.env"
key = "OTHER_VERSION"
source = { type = "github-releases", repository = "acme/other" }
"#;

/// Run a named update pull request job for two pins at 1.0.0, with the given
/// upstream releases. `open` lists the open pull requests of the branch, or is
/// `None` when the branch does not exist. The job must not write anything.
#[allow(clippy::significant_drop_tightening)]
fn run_named_update(demo: &str, other: &str, open: Option<&str>) -> Result<(), String> {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("tools.env"), "DEMO_VERSION=1.0.0\nOTHER_VERSION=1.0.0\n")
        .expect("tools");
    std::fs::write(dir.path().join("pins.toml"), TWO_PINS).expect("pins");
    let mut server = mockito::Server::new();
    let _mocks = [
        ("/repos/acme/tool/releases", demo),
        ("/repos/acme/other/releases", other),
        ("/repos/acme/demo", r#"{"default_branch":"main"}"#),
        ("/repos/acme/demo/git/ref/heads/main", r#"{"object":{"sha":"base"}}"#),
        ("/repos/acme/demo/pulls", open.unwrap_or("[]")),
    ]
    .map(|(path, body)| {
        server.mock("GET", path).match_query(mockito::Matcher::Any).with_body(body).create()
    });
    let _branch = server
        .mock("GET", "/repos/acme/demo/git/ref/heads/updates")
        .with_status(if open.is_some() { 200 } else { 404 })
        .with_body(r#"{"object":{"sha":"tip"}}"#)
        .create();
    let writes = ["PATCH", "POST"]
        .map(|method| server.mock(method, mockito::Matcher::Any).expect(0).create());
    let root = dir.path().to_str().expect("path");
    let command = format!(
        "bin update --version-pins --version-pins-file pins.toml --create-pr --owner acme --repo-name demo --branch-name updates --token ghs_testtoken --repo {root}"
    );
    let result = with_env(&[], || {
        let Commands::Update(args) = parse(&command.split(' ').collect::<Vec<_>>()).command else {
            panic!("expected the update command");
        };
        super::run_update(args, Some(server.url()), None)
    });
    writes.iter().for_each(mockito::Mock::assert);
    result.map_err(|error| format!("{error:#}"))
}

const CURRENT_RELEASE: &str = r#"[{"tag_name":"v1.0.0","draft":false,"prerelease":false}]"#;
const NEWER_RELEASE: &str = r#"[{"tag_name":"v1.1.0","draft":false,"prerelease":false},{"tag_name":"v1.0.0","draft":false,"prerelease":false}]"#;
const OPEN_PROPOSAL: &str = r#"[{"number":7,"html_url":"https://example.test/7"}]"#;

#[test]
fn a_proposal_left_open_after_its_update_was_withdrawn_is_flagged() {
    // 1.1.0 was proposed and then withdrawn, so 1.0.0 is the latest again.
    let flagged = run_named_update(CURRENT_RELEASE, CURRENT_RELEASE, Some(OPEN_PROPOSAL))
        .expect_err("open proposal");
    assert!(flagged.contains("https://example.test/7 is still open"), "{flagged}");
    run_named_update(CURRENT_RELEASE, CURRENT_RELEASE, None).expect("no branch");
}

#[test]
fn a_leftover_branch_is_flagged_when_nothing_is_left_to_update() {
    // Its pull request was merged or closed, but it would block the next update.
    let flagged =
        run_named_update(CURRENT_RELEASE, CURRENT_RELEASE, Some("[]")).expect_err("branch");
    assert!(flagged.contains("branch updates already exists"), "{flagged}");
}

#[test]
fn a_failed_lookup_publishes_nothing() {
    // `other` could be updated, but nobody knows whether `demo` could be too.
    for (other, open) in [
        (NEWER_RELEASE, None),
        (NEWER_RELEASE, Some(OPEN_PROPOSAL)),
        (CURRENT_RELEASE, Some(OPEN_PROPOSAL)),
    ] {
        let failed = run_named_update("[]", other, open).expect_err("failed lookup");
        assert!(failed.contains("lookup failed") && !failed.contains("still open"), "{failed}");
    }
}

#[test]
fn guarded_update_is_another_name_for_update() {
    with_env(&[], || {
        let Commands::Update(args) =
            parse(&["bin", "guarded-update", "--expected-update-digest", "abc"]).command
        else {
            panic!("expected the update command");
        };
        assert_eq!(args.expected_update_digest, "abc");
    });
}

#[test]
fn one_file_named_by_two_paths_is_still_shared() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir(dir.path().join("ci")).expect("directory");
    std::fs::write(dir.path().join("ci/a.yml"), "").expect("file");
    std::fs::write(dir.path().join("ci/b.yml"), "").expect("file");
    let update = |path: &str| {
        [github_actions_maintainer::FileUpdate {
            file: dir.path().join(path),
            updated_content: String::new(),
        }]
    };
    super::ensure_no_shared_files(&update("ci/a.yml"), &update("ci/../ci/a.yml"))
        .expect_err("same file");
    super::ensure_no_shared_files(&update("ci/a.yml"), &update("ci/b.yml")).expect("two files");
}

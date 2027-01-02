# Changelog

<!--
  CHANGELOG.md — What makes this document good:

  A changelog communicates what changed, when, and why — for users deciding
  whether to upgrade and for maintainers tracking regression sources.

  Best practices:
  - Follow https://keepachangelog.com/en/1.1.0/ format.
  - Group entries under: Added, Changed, Deprecated, Removed, Fixed, Security.
  - Use past tense ("Added X") not imperative ("Add X").
  - Link each version header to the GitHub compare or release URL.
  - Never delete entries — changelogs are append-only history.
  - Include the date in YYYY-MM-DD format for every release.
  - For pre-1.0 projects, note breaking changes explicitly.
  - For monorepos / workspaces, consider per-crate changelogs.
  - Automate with tools like git-cliff when commit discipline is strong.

  Standard name: CHANGELOG.md (root)
  When to include: Every project that ships versioned releases.
-->

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- `update --create-pr` with `--cargo` or `--all` puts the refreshed `Cargo.lock` files in the pull request. It changed the manifests only, so builds with `--locked` failed. Where `cargo` cannot refresh them, as in the container action, the run warns and the pull request names the lockfiles that still need `cargo update --workspace`. Lockfiles that Git does not track are left out with a warning
- `update --create-pr` with `--cargo` or `--all` stops before it creates a branch when a changed manifest, or a lockfile that it refreshed, is not the same on the base branch, also if the refresh changed nothing in that lockfile. For a refreshed lockfile, the other manifests, the Cargo configuration and the package sources of the checkout, such as a `vendor` directory, which decide on it too, are compared as well, and so are configurations that only the base branch has. A lockfile that only the base branch has also stops the run. A pull request from an older or edited checkout replaced the whole manifest and could undo changes on the base branch
- `update` with `--cargo` or `--all` plans every update before it writes the first file. A run that failed, for example without `cargo` in the container action, or on a version that does not resolve, had already rewritten the manifests and workflows. When a write fails, the files are put back where possible. If one cannot be put back, the error names it as possibly incomplete: inspect the named files before you run the update again. A version that Cargo cannot find with the configuration of the checkout, including linked and included files, is not looked up in another source: applying updates fails and writes nothing, and `--create-pr` opens a pull request without its lockfiles and a warning that has the error. Correct the version or the package source before you refresh its lockfiles. The same happens if the lockfile that Cargo uses for a workspace is a symbolic link, which needs to be a file for the refresh
- `update --create-pr` works with the default `--repo .` and other relative paths. It created the branch and then failed with "failed to derive repository-relative path"
- `reusable-auto-release.yml` with `create-pr` tags a merged release on the commit that passed its checks even when main has moved on since, instead of skipping it. Versions could be merged and never published, because the checks often took longer than the next merge. A version that main went back from after that commit is not tagged there, even if a later commit brings it back, and the run says why it tagged nothing. The release tool does this with the new `--allow-advanced-base` option
- `reusable-auto-release.yml` with `create-pr` fails and names the version when a required workflow fails or is cancelled on main while a merged version is not tagged yet, instead of ending in a green run. When main has already moved past the commit and every required workflow also started for current main, the run only warns and stays green, because the run for current main decides; check that run
- `release --update-major-alias` only moves the alias forward, instead of always forcing it. A release that finishes after a newer one no longer moves `v1` back to older code. An alias on a separate history stays, with a warning on the run
- `release` skips a merged version, instead of failing, when another run tagged it on an earlier or later commit of the same history while this one was checking it. A tag on the same commit is only a certain skip when it is a different annotated tag; the next entry covers the rest. A tag on a separate history stays an error
- `release` finishes a release when its tag or release request went through but the answer was lost, both for a merged version and for a version commit that the run has just made. When it cannot tell its own tag from the same tag of another run, the published release decides, so only one run reports `released=true`. For this, every published release ends with a hidden comment that names its run. With `draft-release` it stops with an error in both cases, because GitHub allows several drafts for one tag. Then check that no other release run is active for the version, and look for an existing draft before you create one by hand
- `release --draft-release` no longer sends the draft again after a server error or a timeout, because GitHub may have created it and would add a second one. It stops and says to look for the draft first, also when the answer was cut off. `release/README.md` lists the recovery steps
- Tag prefixes and branch names with characters such as `#` or `%` work in every request. A `#` used to cut the name off, so the action asked GitHub about another tag
- `release` no longer makes a merged version it tags the latest release on GitHub when a newer one came out first
- `release` reads all of a repository's tags to find the latest release tag, and fails when there are 10,000 or more. It read only the first 1,000 before, so a release tag after those was missed and the next version could be too low for its changes
- `release --create-pr` closes an open release pull request whose recorded base the base branch has moved past and opens a replacement on the current base, instead of refreshing it in place. GitHub keeps the base a pull request was opened on, so its stale-review rule dismissed every approval on a refreshed proposal ("The merge-base changed after approval") and the release could not merge. The closed pull request records the pending proposal commit, so an overlapping or retried run keeps the version proposed there
- `release` fails with an explicit error when `Cargo.toml` holds a version lower than the highest release tag, instead of bumping from the stale manifest and proposing versions at or below ones already tagged on every run
- `release --dry-run` names the path the real run would take (commit and tag, commit only, tag the merged manifest version, or refresh the release pull request) instead of reporting every mode as "would release"
- `release.yml` writes the Windows archive's `.sha256` file with an LF line ending, like the Unix archives' files. Every `github-actions-maintainer-windows-amd64.zip.sha256` asset published so far (0.4.2 to 0.7.8) ends in CRLF, so `shasum -a 256 -c` and macOS `sha256sum -c` report the archive as missing; check one with `tr -d '\r' < github-actions-maintainer-windows-amd64.zip.sha256 | shasum -a 256 -c` (the hash itself is correct)

### Added

- `reusable-vendored-crates.yml` opens an issue when a vendored crate can go back to its upstream release. The repository records in `.github/vendored-crates.toml` what each copy waits for, and a release that is only newer does not count. See [VENDORED_CRATES.md](VENDORED_CRATES.md)
- `reusable-auto-release.yml` can show on a release pull request what the release changes in the programs. With `release-pictures` it builds the commit before the release and the release commit, runs the same commands on both in a job without secrets, and puts the output as two pictures in one comment, again for every new commit. A capture that fails leaves a note there instead and does not stop the release. `reusable-release-pictures.yml` does the same for release pull requests opened another way
- `release --changelog-file`, also an input of the action and of `reusable-auto-release.yml`, puts a dated section for the new version in the changelog as part of the release commit or pull request. The entries under `[Unreleased]` move into it. Without any, it lists the commits of the release. A section for the version that is already there gets the date instead, and `[Unreleased]` stays as it is. The text comes from the released commit, not from the checkout. The root action runs such a release as `guarded-release`, a name that runtime images without this input reject before anything is written
- `--version-pins` target for `status` and `update`: checks versions declared in `.github/version-pins.toml` against GitHub releases, GitHub tags or crates.io, and optionally requires the apt package to exist for every architecture. `status` exits nonzero for an outdated pin, a vanished package or a failed lookup. `update` exits zero when it changed or proposed every update, and nonzero when a problem remains after that. With `--create-pr`, a failed lookup publishes nothing, and a `--branch-name` branch that exists is never written to. The target runs alone and does not edit a `Cargo.toml`. The `version-pins-checked` output shows that the runtime supports it. The `update-digest` output and the `expected-update-digest` input let a workflow publish exactly the updates it verified
- The root action runs an update that sets `version-pins` as `guarded-update`, a name that runtime images without this input reject. `version-pins-file` or `expected-update-digest` without `version-pins` is refused on every image. Both stop before anything is written
- `--tag-style` option for the `release` command; annotated tag objects are now the default so downstream provenance checks (`git cat-file -t`) pass, with `lightweight` as the opt-out
- `command` input on the root action, which now exposes `pin`, `update`, `status`, and `release` from a single action
- CLI options resolve from the `INPUT_<NAME>` environment variables GitHub sets for container actions when no explicit flag is given

### Changed

- **Breaking for users of the Rust library:** `ReleaseOptions` has the new public field `changelog_file`, so code that builds one with a struct literal no longer compiles. Add `changelog_file: None` to keep the old behavior. The command, the action and the workflows are not affected
- `release --create-pr` keeps the commit of an open proposal when nothing changed since. A second run on the same base, for example after CI and then Security finish, made a new commit, which dismissed approvals and started the checks again
- `auto-release.yml` and `reusable-auto-release.yml` call the root action with `command: release` instead of the `release/` sub-action

### Deprecated

- `release/` sub-action (`ThreatFlux/github_actions/release@<ref>`); use `ThreatFlux/github_actions@<ref>` with `command: release`. It stays functional for the `v0` line and will be removed in the next major version

## [0.4.2] - 2026-08-07

### Fixed

- `release.yml` crates.io publish script died on an indented heredoc terminator before ever publishing; Windows release archives now ship a `.zip.sha256` checksum

## [0.4.1] - 2026-08-07

### Fixed

- `release.yml` native builds run under bash on Windows runners; the release sub-action image is pinned to a semver digest

## [0.4.0] - 2026-08-07

### Added

- `release/` sub-action (`ThreatFlux/github_actions/release@<ref>`) packaging the release command as a prebuilt-image Docker action for any Cargo repository
- `reusable-auto-release.yml` callable workflow wrapping checkout plus the release action
- Moving `v0` major alias tag maintained by the release automation

### Changed

- `auto-release.yml` now dogfoods the release action instead of the bash/python release steps

### Fixed

- Tag pipelines (`release.yml`, `docker.yml`) never ran for pushed tags because tags created with `GITHUB_TOKEN` do not trigger workflows; `auto-release.yml` now dispatches them explicitly on the new tag
- Container signing now also runs for `v*` tag builds instead of only `main`

## [0.3.0] - 2026-08-07

### Added

- `release` CLI command: conventional-commit-driven version bumps, Cargo manifest/lockfile rewriting, and API-driven release commit, tag, and GitHub Release creation

## [0.2.3] - 2026-08-01

### Added

- ARCHITECTURE.md with component map and design decision rationale
- CHANGELOG.md following Keep a Changelog format
- RELEASING.md with maintainer release runbook
- FAQ.md covering common setup and customization questions
- Expanded README_STANDARDS.md with comprehensive style guide
- Mermaid CI/CD pipeline diagram in README.md
- Table of contents and back-to-top navigation in all READMEs
- Centered header blocks with badge rows and quick navigation links

### Changed

- Reframed project identity from "CI/CD Template" to "Rust Project Template"
- Reorganized README.md configuration section into structured tables
- Updated README_TEMPLATE.md to inherit all structural best practices
- Updated Cargo.toml description and keywords

### Maintenance

- Refreshed Rust dependencies and Cargo.lock to the latest compatible stable releases
- Updated Docker and CI toolchains to Rust 1.97.1
- Updated pinned GitHub Actions and security tooling

[Unreleased]: https://github.com/ThreatFlux/github_actions/compare/v0.4.2...HEAD
[0.4.2]: https://github.com/ThreatFlux/github_actions/compare/v0.4.1...v0.4.2
[0.4.1]: https://github.com/ThreatFlux/github_actions/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/ThreatFlux/github_actions/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ThreatFlux/github_actions/compare/v0.2.2...v0.3.0
[0.2.3]: https://github.com/ThreatFlux/github_actions/compare/v0.2.2...v0.3.0

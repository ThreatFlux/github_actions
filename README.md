# GitHub Actions Maintainer

[![CI](https://github.com/ThreatFlux/github_actions/actions/workflows/ci.yml/badge.svg)](https://github.com/ThreatFlux/github_actions/actions/workflows/ci.yml)
[![Security](https://github.com/ThreatFlux/github_actions/actions/workflows/security.yml/badge.svg)](https://github.com/ThreatFlux/github_actions/actions/workflows/security.yml)
[![Crates.io](https://img.shields.io/crates/v/github-actions-maintainer.svg)](https://crates.io/crates/github-actions-maintainer)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.97.1%2B-orange.svg)](https://www.rust-lang.org)

A Rust CLI and a container action that keep GitHub Actions and cargo dependencies current. It pins action refs to commit SHAs, reports and updates action and cargo versions, scans workflows against a baseline policy, and cuts releases from conventional commits. This repository also holds the reusable release workflows that ThreatFlux repositories call.

## Table of Contents

- [What It Does](#what-it-does)
- [Installation](#installation)
- [Current Features](#current-features)
- [CLI](#cli)
- [Token Permissions](#token-permissions)
- [Rate Limits](#rate-limits)
- [GitHub Action Usage](#github-action-usage)
- [Release flow](#release-flow)
- [Reusable Auto Release Workflow](#reusable-auto-release-workflow)
- [Reusable Crate Chain Workflow](#reusable-crate-chain-workflow)
- [Reusable Vendored Crates Workflow](#reusable-vendored-crates-workflow)
- [Migrating to the Unified Action](#migrating-to-the-unified-action)
- [Development](#development)
- [Security](#security)
- [License](#license)

## What It Does

`github-actions-maintainer pin` scans workflow files, finds floating GitHub Action refs such as:

```yaml
- uses: actions/checkout@v4
```

and rewrites them to immutable commit SHAs while keeping the original ref as a comment:

```yaml
- uses: actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd  # v4
```

That preserves operator intent while eliminating runtime drift from moving tags and branches.

## Installation

```bash
cargo install github-actions-maintainer --locked
github-actions-maintainer pin --dry-run
```

Prebuilt archives are attached to each [GitHub release](https://github.com/ThreatFlux/github_actions/releases), and the same CLI ships as a container image, `ghcr.io/threatflux/github_actions`. In a workflow, use the [action](#github-action-usage) instead.

## Current Features

- Pins the ref already declared in the workflow instead of upgrading to a newer major automatically
- Supports GitHub-hosted actions with nested paths such as `github/codeql-action/init@v3`
- Skips local actions, Docker actions, and dynamic expressions like `${{ matrix.action }}`
- Offers `--dry-run` for previewing rewrites before touching files
- Can update actions to the latest GitHub release, with tag fallback when releases are absent
- Can report current tracked versions versus latest upstream versions without rewriting files
- Can scan `Cargo.toml` manifests, find the latest stable crates.io versions, and update supported cargo dependency requirements
- Reports unmanaged cargo dependency shapes such as `path`, `git`, and `workspace = true` entries instead of rewriting them
- Can check and update [declared version pins](#declared-version-pins): versions written by hand in `.env` files, Dockerfile arguments and catalogs
- Can create a remote branch and pull request with labels instead of rewriting the checked-out repo
- Can scan workflows for explicit Bash/sh and Python usage in `run:` blocks and `shell:` declarations
- Can report baseline workflow policy findings for unpinned actions, missing explicit permissions, write-level permissions, and missing job timeouts
- Retries GitHub API calls with exponential backoff and respects `Retry-After` plus rate-limit reset headers. Only the request that creates a draft release is not sent again when GitHub may have carried it out
- Validates token scopes before remote PR creation so missing `repo` or `workflow` permissions fail early

## CLI

The examples run the tool from a checkout of this repository. With an installed binary, replace `cargo run --` with `github-actions-maintainer`.

```bash
cargo run -- pin --dry-run
cargo run -- update --dry-run
cargo run -- update --cargo --dry-run
cargo run -- update --all
cargo run -- update
cargo run -- status
cargo run -- status --cargo
cargo run -- policy
cargo run -- policy --fail-on-findings
cargo run -- pin --repo /path/to/repo --workflows-path .github/workflows
```

Options for `pin`, `update`, `status` and `policy` (`github-actions-maintainer <command> --help` lists them all):

- `--repo`: repository root to scan, defaults to `.`
- `--workflows-path`: relative workflow directory, defaults to `.github/workflows`
- `--token`: optional GitHub token, also read from `GITHUB_TOKEN`
- `--dry-run`: report rewrites without applying them
- `--cargo`: target cargo package dependencies
- `--github-actions`: target GitHub Actions updates explicitly
- `--all`: target both GitHub Actions and cargo package dependencies
- `--version-pins`: target the versions declared in `--version-pins-file`; not part of `--all`
- `--expected-update-digest`: publish only the updates an earlier `update` step reported
- `--version-pins-file`: pin declarations, defaults to `.github/version-pins.toml`
- `--create-pr`: create a remote branch and pull request instead of editing files locally
- `--owner` and `--repo-name`: remote repository coordinates for PR creation
- `--labels`, `--title`, `--commit-message`, `--base-branch`, `--branch-name`: control remote PR creation
- `--check-scripts` / `--check-policies`: enable or disable the `policy` script and policy scans, both enabled by default
- `--fail-on-findings`: make `policy` exit non-zero when it finds script usage or policy violations

Options for `release`, which also takes `--repo`, `--token`, `--owner`, `--repo-name`, `--base-branch`, `--commit-message` and `--dry-run`:

- `--bump`: `auto` (default, from conventional commits), `major`, `minor` or `patch`
- `--minimum-bump`: lowest bump to release with `--bump auto`; requires `--create-pr`
- `--pre-v1-breaking-minor`: infer a minor bump for breaking changes before 1.0
- `--tag-prefix`: prefix for release tags, defaults to `v`
- `--tag-style`: `annotated` (default) or `lightweight`
- `--update-major-alias`: also move the major alias tag, such as `v0`, forward. An alias on a later commit stays, and one that can't move forward stays with a warning
- `--notes-file`: where release notes are written, defaults to `release_notes.md`. A dry run writes them too, and a file already there is replaced
- `--create-pr`: stage the release on a pull request instead of publishing directly
- `--release-branch`: branch for that pull request, defaults to `automation/release`
- `--extra-files`: comma-separated files to stage into the release commit alongside the version rewrites
- `--phase`: `all` (default), `bump` to commit the version bump without tagging it, or `tag` to release the version the manifest already holds
- `--draft-release`: leave a new release unpublished for separately verified native assets; defaults to `false`
- `--expected-head`: optional exact branch commit that passed validation; by default, fail before release analysis or writes if the branch head differs. The one exception is `--allow-advanced-base` with `--create-pr`, under the conditions listed there
- `--changelog-file`: changelog that gets a dated section for the new version in the same commit; see [A dated changelog section](release/README.md#a-dated-changelog-section)
- `--allow-advanced-base`: with `--expected-head`, `--create-pr` and `--phase all`, and without `--extra-files`, still tag the merged version that commit holds after the branch has moved past it, unless it is too low for its commits, the branch went to a lower one after that commit, or the run can't confirm that it did not; defaults to `false`, and fails without a nonempty `--expected-head`
- `--analysis-sha`: immutable candidate commit for a read-only preview; bind commit history and consulted Cargo data to this source, never the moving main head

Command behavior:

- `pin`: pin the ref already declared in the workflow
- `update`: move selected dependencies to the latest upstream version. By default it targets GitHub Actions; add `--cargo` or `--all` for cargo support
- `status`: report current tracked versions, latest upstream versions, and whether a change is needed for the selected target set
- `policy`: scan workflow files for explicit Bash/Python script usage and baseline workflow policy findings without modifying files
- `update` without `--create-pr`: apply changes locally in the checked-out repository, which is the equivalent of the original tool's stage mode
- `release`: bump the Cargo version from conventional commits, then create the release commit, tag, and GitHub Release through the API (see below)

Cargo update support currently manages registry-backed dependencies that declare a direct version requirement such as:

- `reqwest = "0.12.13"`
- `serde = { version = "^1.0.200", features = ["derive"] }`
- `regex = { version = "~1.10.0" }`

The updater preserves the existing requirement operator where possible and skips unsupported forms such as multi-range requirements, `path` dependencies, `git` dependencies, and `workspace = true` references.

Applying cargo updates to a checkout also refreshes each `Cargo.lock` that Cargo uses, with `cargo update --workspace`. A member can have an old one next to its manifest, which stays as it is. `cargo` must be on the `PATH` only when a manifest changes and the checkout has a `Cargo.lock` next to any manifest, even one that Cargo does not use. All updates are planned before the first file is written, so a run without `cargo`, or one that fails to resolve a version, changes nothing. If a write fails later, the files written so far are put back where possible; inspect every file that the error names as possibly incomplete before you run the update again. With `--dry-run` alone, the run names every lockfile that it found, but does not check which of them Cargo uses and whether they resolve. With `--create-pr --dry-run` it does: it refreshes them in a temporary copy if there is `cargo`, counts those that Git tracks and that change, and warns if they do not resolve. It opens no pull request and does not compare anything with the base branch. The container action has no `cargo`: use `create-pr` or `dry-run` for cargo updates there.

A pull request opened with `--create-pr` contains the refreshed `Cargo.lock` files that Git tracks, and a warning names each one that it does not. Every changed manifest, with or without `cargo`, and every refreshed lockfile, even one that the refresh leaves as it is, must be the same in the checkout as on the base branch; otherwise the run fails before it creates a branch. Other line ends do not matter here, and those files keep the line ends of the base branch in the pull request if it has only one kind there. The same holds for the files of the checkout that Cargo read for a lockfile: the other manifests of its workspace and path dependencies, those in the directories above them, where Cargo looks for a workspace, a workspace that one of them names, each Cargo configuration in the checkout that Git tracks, with the files that it includes, and the manifests, checksums and index of every package source in the checkout that it names, such as a `vendor` directory. Those of a package source are compared as Git stores them, so other line ends matter there unless Git converts them. If a lockfile that Cargo uses is a symbolic link, or if Git does not track a manifest, a file of a package source in the checkout, or a configuration that has or includes patches, overrides, package sources or the index of a registry, or if the checkout does not have a tracked manifest or Cargo configuration, or if Cargo does not use a package of the repository there that the lockfile lists, also if only another version of it is there, the pull request leaves the lockfiles as they are and names them. If a lockfile is missing in the checkout and still in its Git index, or if that holds for the manifest next to it, the pull request names the lockfile. Without Git, as in the container action, the run fails instead, because nothing shows that the checkout had it. The other lockfiles can still be refreshed if all manifests are there. The run fails instead if the base branch has a lockfile next to a manifest, in any directory that the update scans, and the Git index of the checkout does not have both, because that lockfile can depend on an updated manifest. It scans all directories except `target`, `node_modules`, `.git`, `.hg` and `.svn`. For this check, GitHub has to list the whole base branch at once. It does that for up to 100,000 entries, which are files and directories together, and up to 7 MB. The run fails before it creates a branch if the base branch has more than that. For a pull request with refreshed lockfiles, the same holds for Cargo configurations and for a manifest above one of the others, and the symbolic links on the way to all those files must be the same. A link on the base branch in place of a directory that the checkout does not have stops the run too, because such a file could be behind it.

The lockfiles are refreshed in a temporary copy next to the checkout, with the Cargo configuration of the checkout. The project files of the checkout stay as they are. Cargo can write its caches to its home directory, also if that is in the checkout. Only when that directory cannot be used, because it is read-only or in another Cargo workspace, the copy goes to the system's temporary directory. That does not happen if a Cargo configuration or toolchain file above the checkout would then have no effect or name other paths, as with a link to the `CARGO_HOME` directory and relative paths in its configuration, or if there is one above the temporary directory. The refresh also fails if the checkout has such an old lockfile and the workspace of its package is above the checkout, if the lockfile of a workspace is a symbolic link, if the configuration of the checkout includes a file, overrides a package with a path, or names a directory as package source, that the copy does not have or that is another one from there, if a relative path leads to another package from the system's temporary directory than from the checkout, or if Cargo would read an updated manifest in the checkout instead of its copy, as with an absolute path to a package or a package source of the checkout, or a path in the configuration of a `CARGO_HOME` directory that is itself in the checkout. Use a relative path in a manifest or `.cargo` of the checkout instead. `resolver.lockfile-path` has no effect on the refresh, which is always for the `Cargo.lock` of the workspace.

When the refresh fails, for example because a version cannot be found, the outcome depends on the run:

- Applying updates to a checkout fails and writes nothing.
- `--create-pr` still opens a pull request. It has the manifests, and with `--all` the workflows, but not the lockfiles. The run prints a warning with the reason, and the pull request names each lockfile that needs `cargo update --workspace` before builds with `--locked` pass. The pull request points to that warning. If Cargo could not find a version, correct the version or the package source first. The same happens when `cargo` or `git` is missing, so always in the container action.

> [!IMPORTANT]
> This describes versions after 0.9.0. In 0.9.0 and earlier, `update` writes the manifests before it runs `cargo`. If it then fails, inspect the checkout, because the edits stay there. A pull request from these versions never updates `Cargo.lock` and has no warning about it, so check the lockfile yourself. To see which version the action runs, look at the image in its `runtime/Dockerfile`: it can be older than the ref of the action that you use.

Policy scanning reports:

- unpinned action references that do not use a full 40-character commit SHA (high)
- `permissions: write-all` (high) and other write-carrying shorthand values (medium)
- individual `<scope>: write` permission entries, with `id-token: write` treated as low
- workflows with no explicit top-level `permissions` block (medium)
- jobs with no `timeout-minutes` (medium)

Script scanning reports explicit Bash/sh and Python usage, both from `shell:` declarations and from interpreter invocations inside `run:` blocks. Both scans are read-only; pair them with `--fail-on-findings` to gate a pull request.

### Declared version pins

Some versions are written by hand where no package manager looks: a line in an
`.env` file, an `ARG` in a Dockerfile, an entry in a JSON catalog. Declare them
in `.github/version-pins.toml`:

```toml
schema = 1

[[pin]]
name = "example-cli"
file = "tools/versions.env"
key = "EXAMPLE_CLI_VERSION"       # KEY=value, also after export, ARG or ENV
source = { type = "github-releases", repository = "example/cli" }

[[pin]]
name = "example-server"
file = "Dockerfile"
pattern = 'example-server=1:(?P<version>[0-9.]+)-1'
track = "minor"
source = { type = "github-tags", repository = "example/server", tag-prefix = "server-" }

[pin.apt]
repository = "https://packages.example.com/ubuntu"
suite = "noble"
component = "main"                # default
package = "example-server"
version = "1:{version}-1"
architectures = ["amd64", "arm64"]
```

| Field | Meaning |
|---|---|
| `key` or `pattern` | Where the version is. A `pattern` needs a `version` group. Every match must hold the same version, and `update` rewrites them all. |
| `source` | `github-releases` or `github-tags` with `repository` and an optional `tag-prefix` (default `v`), or `crates-io` with `crate`. Drafts, prereleases and yanked versions never count. A tag does not say whether its release is a prerelease, so `github-tags` only skips names with a suffix such as `-rc.1`. |
| `track` | `major` (default) stays on the pinned major version, `minor` on the pinned minor version. A newer version outside the track is shown as `newer-line` and does not fail the run. |
| `report-only` | `true` reports an outdated pin but never rewrites it. Use it when a version cannot change alone, for example next to a checksum. |
| `apt` | The package the pin installs. `update` proposes a version only when the repository lists it for every architecture. |

```bash
cargo run -- status --version-pins              # report, exit 1 on any problem
cargo run -- update --version-pins --dry-run    # show the edits
cargo run -- update --version-pins --create-pr --branch-name automation/version-pins
```

`status --version-pins` exits nonzero when a pin is outdated, when the apt
repository no longer lists the pinned package, or when a lookup failed. `update`
applies or proposes what it can and then exits nonzero if a problem remains. A
failed lookup is always reported as `lookup-failed`, never as current, and with
`--create-pr` nothing is published while one fails. The apt
check only reads the package index to see whether a version exists. It does not
verify the repository signature; the build that installs the package must.

Do not run this on untrusted changes from a runner that can reach internal
networks, because the pin file chooses which servers are contacted.

`--version-pins` runs alone. It cannot be combined with `--github-actions`,
`--cargo` or `--all`.

Give scheduled runs a fixed `--branch-name`, so that one proposal is open at a
time. A run never writes to a branch that exists: it fails and names the open
pull request, if there is one, also when nothing is left to update. Merge or
close that pull request. Check that no running job and no other pull request uses
the branch, then delete it. The next run proposes the current updates.

The pull request is refused if a file on the base branch differs from the one the
update was built from, also if only the line ends do, or is a link or an
executable file there. The update is published exactly as its digest names it.

A pin in a `Cargo.toml` must be `report-only`, because an edit would leave the
lockfile behind. Update dependencies with `--cargo`.

A value of only spaces for `version-pins`, `version-pins-file` or
`expected-update-digest` is refused, and so is setting one of them where it has
no effect. An exactly empty action input counts as unset, because GitHub passes
an unset input that way. On the command line an empty value is refused too.

Two pins may not cover the same text in a file.

An older runtime image rejects an `update` with `version-pins`, but `status`
ignores the input there and would report success without checking anything.
Assert the output in a workflow:

```yaml
      - id: pins
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: status
          version-pins: "true"
      - run: test "${CHECKED:-0}" -gt 0
        env:
          CHECKED: ${{ steps.pins.outputs.version-pins-checked }}
```

Remote update mode:

```bash
cargo run -- update \
  --cargo \
  --create-pr \
  --owner ThreatFlux \
  --repo-name github_actions \
  --token "$GITHUB_TOKEN"
```

Remote update mode will:

- validate the token before mutating repository state
- resolve the default branch when `--base-branch` is not provided
- create a tree/commit/branch through the GitHub API
- open a pull request and attach any requested labels

Release mode:

```bash
# Outside GitHub Actions, pass --owner/--repo-name (or set GITHUB_REPOSITORY).
cargo run -- release --dry-run \
  --owner ThreatFlux \
  --repo-name github_actions \
  --token "$GITHUB_TOKEN"
cargo run -- release \
  --owner ThreatFlux \
  --repo-name github_actions \
  --update-major-alias \
  --token "$GITHUB_TOKEN"
```

`release` runs entirely through the GitHub REST API — no `git`, `gh`, or `cargo` binaries are needed at runtime — so it works inside minimal containers:

1. Reads the current version from `Cargo.toml` (`[package].version`, falling back to `[workspace.package].version`).
2. Finds the latest `--tag-prefix` semver tag and classifies the conventional commits since it (`feat:` → minor, `fix:` → patch, `!`/`BREAKING CHANGE` → major). Merge commits are skipped, except that with `--create-pr` a breaking-change marker on one counts. When no commit warrants a release it exits successfully with `released=false`; `--bump major|minor|patch` forces a release.
3. Rewrites the version across workspace member manifests, internal dependency pins, and `Cargo.lock`. Independently locked tracked consumers such as `fuzz/` also update the owned path package and its explicit lock references; their own package versions remain unchanged.
4. Creates the release commit directly on the base branch (fast-forward only — if the branch advanced past the analyzed head, the run skips cleanly), the `vX.Y.Z` tag (annotated by default so provenance checks like `git cat-file -t` pass; `--tag-style lightweight` opts out), an optional major alias tag that only moves forward (`--update-major-alias`), and the GitHub Release with grouped release notes: Breaking Changes, Features, and Bug Fixes. A release with none of those (for example `--bump patch` over `ci:`, `build:`, `chore:`, and `docs:` commits) lists its other conventional commits under Maintenance instead, leaving out the tool's own `chore: release vX.Y.Z` bump commit.
5. Writes release notes to `--notes-file` and `released`/`version`/`tag`/`commit`/`release-url`/`notes-file` outputs to `$GITHUB_OUTPUT` when set.

Automation that gates a specific commit should pass `--expected-head <full-commit-sha>` (action input `expected-head`). A different head or a later publication race fails the guarded request, except that `--allow-advanced-base` with `--create-pr` can still tag a merged version on that commit (see [A merged release when main moves on](#a-merged-release-when-main-moves-on)). Read-only reusable previews instead pass `analysis-sha`, binding history and all consulted Cargo data to the requested immutable commit. That input requires `--dry-run` and cannot be combined with `--expected-head`. Library callers can use `preview_at_commit` or `release_at_head` without changing `ReleaseOptions`. Legacy direct dry runs without an analysis SHA retain their local-data behavior.

Native publishers on repositories with immutable releases can opt into
`--draft-release` (action/reusable workflow input `draft-release: true`). The
default remains `false`, preserving the existing Cargo release behavior. Library
callers use `ReleasePublisher::with_draft_release(true)` without changing
`ReleaseOptions` or the existing `GitHubClient::create_release` API.

With this option, `released=true` means the release object was created and
`release-draft=true` identifies it as unpublished. Neither output proves native
asset completion. The caller must bind the tag to its exact source, attach and
verify its complete expected asset inventory, then explicitly publish the draft
once. GitHub recommends this [draft, attach, publish sequence](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases)
for immutable releases. The central publisher never publishes the draft later.
When a run stops because it cannot tell whether the draft exists, follow
[Recover a tag without a release](release/README.md#recover-a-tag-without-a-release).

An existing tag still returns `released=false`; a retry never overwrites,
deletes or republishes its draft or published release. After an asset upload or
dispatch failure, the native workflow must verify the existing draft/source and
resume its own bounded completion policy. An incomplete published immutable
release needs a new version; this option does not repair it. Consumers must pin
a newly qualified central release and sealed runtime supporting `--draft-release`.
The reusable writer refuses an older runtime before obtaining its write token.

Release mode requires a token with `contents: write` on the target repository. The `workflow` scope is not required because release commits only touch Cargo manifests.

Nested consumers are selected through actual in-repository path dependencies, including renamed and inherited requirements. Write releases discover nested manifest/lock pairs from the analyzed tree and verify every source used to include or exclude a consumer against its regular-file blob; untracked sources, symlinks, registry entries and historical package copies cannot become owned release entries. Explicit and implicit nested workspace members and safe in-repository explicit `package.workspace` inheritance are supported without changing consumer package versions. Unrelated historical fixtures that have no owned path dependency remain untouched. The publisher stops with an actionable error for owned patch/replace redirection, stale or missing required owned path lock entries, and ambiguous local path identities. Refresh that active consumer lock before retrying; historical package copies are not guessed to be current owned packages. Explicit candidate previews require consulted Cargo data to match their immutable commit; candidate scripts, source code and Git configuration are never executed.

#### Splitting a release across two runs

`--phase` exists for one problem: an artifact that has to be built *from* the released version cannot be referenced *by* that release, because the version-tagged artifact only exists once the tag does. A container action pinning its own runtime image is the canonical case — releasing in one pass would tag a tree that still pins the previous binary.

Splitting the release breaks the cycle:

1. `--phase bump` bumps the manifest and commits it, then stops. `released=false`, `version` holds the pending version, and `commit` holds the version commit. Nothing is tagged, so the version stays claimable.
2. Build and publish whatever has to carry that version. It is built from a tree whose manifest already reads the released version.
3. `--phase tag` releases the version the manifest already holds — no second bump — and stages `--extra-files` into the commit the tag points at, so a digest resolved in step 2 lands inside the tag.

The tagged tree and the artifact's source then differ only in the files staged in step 3. `--phase tag` skips when the manifest version is already tagged and never bumps. Without `--create-pr` it uses the previously chosen version regardless of the commit range. With `--create-pr` it fails when the commits since the last tag need a higher version, and `--phase bump` then proposes the correction. In that mode `--phase bump` only proposes a version change, and `--phase tag --extra-files …` only proposes the supplied files on the release branch. After both merge, `--phase tag` with no extra files publishes the existing reviewed commit.

This repository's own `auto-release.yml` runs both phases; see [Release flow](#release-flow).

## Token Permissions

Remote PR mode requires a GitHub token with the equivalent of:

- `repo` or `public_repo`
- `workflow`

`pin`, `update --dry-run`, and `status` can run without a token. Authenticated requests are still recommended for GitHub-backed operations to raise API rate limits.

## Rate Limits

The GitHub client retries transient failures and rate-limited responses, with one exception: it does not send the request for a draft release again after a server error or a timeout, because that could leave two drafts (see [Recover a tag without a release](release/README.md#recover-a-tag-without-a-release)). The crates.io client also retries `429` and `5xx` responses with `Retry-After` handling.

GitHub handling includes:

- `429 Too Many Requests`
- `403 Forbidden` responses that carry rate-limit exhaustion headers
- server-side `5xx` responses
- connection and timeout errors from the HTTP client

When GitHub returns reset metadata, the client sleeps until the reset window instead of blindly retrying.

## GitHub Action Usage

One action ships every command. Reference it as `ThreatFlux/github_actions@<ref>`
(the root [`action.yml`](action.yml)) and select the behavior with `command`:

| `command` | What it does |
|---|---|
| `pin` | Rewrite floating action refs in workflow files to the commit SHA they resolve to today. |
| `update` | Move GitHub Actions and/or cargo dependencies to their latest upstream version, locally or on a pull request. |
| `status` | Report current versus latest versions without writing anything. |
| `policy` | Report script usage and baseline workflow policy findings without writing anything. |
| `release` | Bump the Cargo version from conventional commits and publish the release commit, tag, and GitHub Release — or stage them on a release pull request. |

The action is a Docker container action built from
[`runtime/Dockerfile`](runtime/Dockerfile), which pulls a digest-pinned
prebuilt image, so it starts in seconds instead of compiling from source.

### Inputs

| Input | Commands | Default | Description |
|---|---|---|---|
| `command` | all | `pin` | Command to run: `pin`, `update`, `status`, `policy`, or `release`. |
| `token` | all | `${{ github.token }}` | GitHub token. Required for remote pull request creation and for `release`; recommended everywhere to raise API rate limits. |
| `owner` / `repo-name` | all | from `GITHUB_REPOSITORY` | Target repository coordinates. |
| `repo` | all | `.` | Path to the checked-out repository. |
| `base-branch` | `update`, `release` | repository default branch | Base of the dependency pull request, or the branch to release from. |
| `dry-run` | all | `false` | Analyze and report without changing repository files or creating commits, tags, releases, or pull requests. A dry run of `release` still writes its notes to `notes-file` and replaces a file already there. |
| `create-pr` | `update`, `release` | `false` | Open a dependency-update pull request, or stage the release on a release pull request instead of publishing directly. |
| `draft-release` | `release` | `false` | Create an unpublished draft object; the native caller owns verified asset completion and explicit publication. |
| `commit-message` | `update`, `release` | per command | `Update dependencies` for `update`; `chore: release v{version}` for `release`. |
| `workflows-path` | `pin`, `update`, `status`, `policy` | `.github/workflows` | Workflow directory relative to the repository root. |
| `github-actions` | `update`, `status` | `false` | Include GitHub Actions workflow updates. |
| `cargo` | `update`, `status` | `false` | Include cargo package dependency updates. |
| `all` | `update`, `status` | `false` | Include both GitHub Actions and cargo updates. |
| `version-pins` | `update`, `status` | `false` | Check [declared version pins](#declared-version-pins), and nothing else. |
| `expected-update-digest` | `update` | empty | The `update-digest` of an earlier step. Needs `version-pins`. The run fails before writing anything if the updates differ. |
| `version-pins-file` | `update`, `status` | `.github/version-pins.toml` | Pin declarations, relative to the repository root. |
| `branch-name` | `update` | generated | Branch name for the dependency-update pull request. |
| `labels` | `update` | `dependencies` | Comma-separated labels for the dependency-update pull request. |
| `title` | `update` | `Update dependencies` | Title for the dependency-update pull request. |
| `check-scripts` | `policy` | `true` | Report explicit Bash/sh and Python usage in `run:` and `shell:` blocks. |
| `check-policies` | `policy` | `true` | Report unpinned actions, permission, and job timeout findings. |
| `fail-on-findings` | `policy` | `false` | Fail the action when the scan reports any finding. |
| `expected-head` | `release` | none | Exact validated branch commit. By default, a different branch head is rejected before release analysis or writes. The one exception is `allow-advanced-base` with `create-pr`, under the conditions in the next row. |
| `allow-advanced-base` | `release` | `false` | With `expected-head` and `create-pr`, still tag the merged version that commit holds after the branch has moved past it. Works only with `phase: all` and without `extra-files`. Nothing else is written from an older commit. The version is not tagged when it is too low for its commits, when the branch went to a lower one after that commit, or when the run can't confirm that it did not. The run reads up to 100 later states of the branch, and each needs a readable `Cargo.toml`. See [A merged release when main moves on](#a-merged-release-when-main-moves-on). Fails when `expected-head` is missing or blank. |
| `analysis-sha` | `release` | none | Immutable commit for a dry-run preview; cannot enable writes or be combined with `expected-head`. |
| `bump` | `release` | `auto` | `auto`, `major`, `minor`, or `patch`. |
| `minimum-bump` | `release` | none | Lowest bump to release with `auto`: `major`, `minor`, or `patch`. Requires `create-pr`. |
| `pre-v1-breaking-minor` | `release` | `false` | Infer a minor bump for breaking changes before 1.0. |
| `tag-prefix` | `release` | `v` | Prefix for release tags. |
| `tag-style` | `release` | `annotated` | `annotated` or `lightweight`. |
| `update-major-alias` | `release` | `false` | Also move the major alias tag (for example `v0`) forward to the new release. An alias on a later commit stays, and one that can't move forward stays with a warning on the run. |
| `notes-file` | `release` | `release_notes.md` | Where generated release notes are written, including on dry runs. Replaces a file that is already there. |
| `release-branch` | `release` | `automation/release` | Automation-owned branch used with `create-pr`; must use the `automation/release` prefix. |
| `extra-files` | `release` | none | Comma-separated repository-relative files to stage into the release commit, for values that can only be resolved at release time. |
| `changelog-file` | `release` | none | Repository-relative changelog that gets a dated section for the new version in the release commit or pull request. See [A dated changelog section](release/README.md#a-dated-changelog-section). |
| `phase` | `release` | `all` | `all`, `bump` (commit the version bump without tagging), or `tag` (release the version the manifest already holds). |

### Outputs

Every output except `version-pins-checked` and `update-digest` is set by `release` and is empty for
the other commands.

| Output | Description |
|---|---|
| `version-pins-checked` | Set by `status` and `update` with `version-pins`: how many pins were looked up. Empty when the runtime image predates the feature. |
| `update-digest` | Set by `update` with `version-pins`: SHA-256 of the paths and new contents of the updates. Set even when there is nothing to update. |
| `released` | `true` when this run created a release, otherwise `false`. Also `true` for an unpublished draft, so check `release-draft` too before you treat the release as published. |
| `release-draft` | `true` only for a newly created unpublished draft; native asset completion and publication remain pending. |
| `version` | Version the run worked out, without the tag prefix. Also set on dry runs, release pull requests, skips and unpublished drafts. This run published it only when `released` is `true` and `release-draft` is `false`. |
| `tag` | Tag name for that version. Also set when the run released nothing, so check `released` first. |
| `commit` | SHA of the commit the run tagged, committed, or proposed in the release pull request; empty on dry runs. With `phase: bump` this is the version commit the `tag` phase builds on. |
| `release-url` | URL of the created GitHub Release or unpublished draft; empty unless `released`. |
| `notes-file` | Path to the generated notes file, empty when no notes were generated. |
| `release-pr-number` | Number of the created or updated release pull request. |
| `release-pr-url` | URL of the created or updated release pull request. |
| `release-branch` | Branch used for the release pull request. |
| `analysis-sha` | Commit a dry run with the `analysis-sha` input analyzed. Empty otherwise. |

### `command: pin`

```yaml
jobs:
  pin:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Pin workflow action refs
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: pin
          token: ${{ secrets.GITHUB_TOKEN }}
```

`pin` rewrites the checked-out files in place; commit them yourself, or add
`dry-run: "true"` to report the rewrites without touching the working tree.

### `command: status`

```yaml
      - name: Report dependency drift
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: status
          all: "true"
          token: ${{ secrets.GITHUB_TOKEN }}
```

`status` never writes; `contents: read` is enough.

### `command: policy`

```yaml
      - name: Scan workflow policy
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: policy
          fail-on-findings: "true"
```

`policy` reads only the checked-out workflow files, so it needs no token and
`contents: read` is enough. Narrow the scan with `check-scripts: "false"` or
`check-policies: "false"`; drop `fail-on-findings` to report without failing the
job.

### `command: update`

```yaml
jobs:
  update:
    runs-on: ubuntu-latest
    permissions:
      contents: read
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - name: Update workflow and cargo dependencies
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: update
          all: "true"
          repo: /github/workspace
          create-pr: "true"
          token: ${{ secrets.DEPENDENCY_UPDATE_TOKEN }}
          owner: ${{ github.repository_owner }}
          repo-name: ${{ github.event.repository.name }}
```

`create-pr: "true"` publishes through the GitHub API rather than editing the
checkout, so the job itself needs no write permission — but the *token* does.
Updating files under `.github/workflows/` requires the `workflow` scope, which
the default `GITHUB_TOKEN` does not have; use a PAT or GitHub App token there.
Without `create-pr`, `update` edits the checked-out workflow files and you commit
them. Cargo updates need `create-pr` here when the repository has a `Cargo.lock`,
because the image has no `cargo`; without `create-pr` such a run fails and changes
nothing. For the same reason the pull request does not update `Cargo.lock`, and
says so: run `cargo update --workspace` on its branch before you merge it.

Both need an action whose `runtime/Dockerfile` names an image after 0.9.0. With
0.9.0, also if you pin a later commit of this repository that still uses that image,
a run without `create-pr` can fail and leave changed manifests behind, so inspect
the checkout. Its pull request does not mention `Cargo.lock`: check whether the
lockfile needs an update even when there is no warning. It also needs the
`repo` of the example with `create-pr`: with a relative path, like the default, it
fails after it created the branch.

### `command: release`

Direct mode publishes the release commit, tag, and GitHub Release:

```yaml
jobs:
  release:
    runs-on: ubuntu-latest
    permissions:
      contents: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - id: release
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: release
          token: ${{ secrets.GITHUB_TOKEN }}
          update-major-alias: "true"
      - if: steps.release.outputs.released == 'true'
        run: echo "Released ${{ steps.release.outputs.tag }} -> ${{ steps.release.outputs.release-url }}"
```

Release-pull-request mode stages the version bump on the automation-owned
branch and opens or refreshes one pull request instead of publishing:

```yaml
jobs:
  release-pr:
    runs-on: ubuntu-latest
    permissions:
      contents: write
      pull-requests: write
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - id: release
        uses: ThreatFlux/github_actions@v0 # pin to a SHA in production
        with:
          command: release
          token: ${{ secrets.GITHUB_TOKEN }}
          create-pr: "true"
          release-branch: automation/release
      - name: Report the release pull request
        run: |
          echo "PR #${{ steps.release.outputs.release-pr-number }} on ${{ steps.release.outputs.release-branch }}"
          echo "${{ steps.release.outputs.release-pr-url }}"
```

A proposal returns `released=false` and reports the pull request through
`release-pr-number`, `release-pr-url`, and `release-branch`. Automatic runs
retain a higher version already proposed in an open release pull request.
When the base branch has moved past the base GitHub recorded for the open
release pull request, the run closes it and opens a replacement on the current
base. GitHub's stale-review rule would otherwise dismiss every approval on the
older pull request. The closed pull request's body names the proposal commit
that is still pending, so a run that starts before the replacement opens, or
after it failed to open, keeps the version proposed there. The marker also
names the account that closed it and when, and counts only while that closure
is still the latest. A release pull request closed by hand, including one reopened
and closed again after a replacement marked it, has its version dropped. A marker
that the replacing run has not named yet counts while the pull request has never
been reopened; once it has been, the run stops and asks for the marker to be
removed or the pull request reopened. If GitHub shows the proposal reopened,
or closed again, between the replacing run's close and its check of that close,
the run opens no replacement and reports a skipped race.

After the proposal merges, the next run checks its manifest version against
the commits since the latest release tag. If that version covers the range,
the action tags the validated branch head. If the range needs a larger bump,
the action proposes a corrected version for review. An incomplete range
prevents tagging. After a version is tagged, later runs bump from it as usual.
Maintenance-only commits such as `chore:` and `docs:` produce no automatic bump.

Reviewed release analysis also counts explicit breaking markers on two-parent
merge commits. It accepts a conventional breaking subject or a
`BREAKING CHANGE:` / `BREAKING-CHANGE:` trailer. The terminal trailer
section may contain adjacent trailers and indented continuation paragraphs
separated by blank lines. Markers inside Markdown code are ignored.
With `PR_TITLE` merge messages, a classic GitHub merge wrapper can carry the
breaking subject in its first non-empty body line. Release analysis requires
GitHub to link that exact merge SHA to the named merged PR and corroborate the
line with its title. The repository's current merge default is irrelevant to
that historical comparison. Ordinary merge subjects,
including release-bump merges, still do not contribute a bump.

### Tokens and downstream pipelines

GitHub suppresses workflow triggers for events created with the default
`GITHUB_TOKEN`: the tag `release` creates will **not** start your tag-triggered
(`on: push: tags:`) workflows. Pick one of:

1. **Same-workflow chaining (no extra secrets):** gate follow-on jobs on
   `steps.release.outputs.released == 'true'`, or dispatch the tag pipelines
   explicitly — `workflow_dispatch` is exempt from the suppression rule. The
   dispatching job needs `permissions: actions: write`. With `draft-release`,
   `released` is also `true` for an unpublished draft. A job that announces or
   uses the published release must also check `release-draft != 'true'`.
2. **GitHub App or PAT token:** pass it as `token` and the created tag triggers
   `on: push: tags:` workflows natively.
3. **No downstream pipelines:** the default `GITHUB_TOKEN` is all you need.

`release` needs a token with `contents: write` (plus `pull-requests: write` for
`create-pr`). The `workflow` scope is not required, because release commits
only touch Cargo manifests.

### Branch protection

Direct-mode `release` pushes the release commit to the base branch
(fast-forward only). On a protected branch, add a bypass for the identity the
token represents — for rulesets, add the GitHub Actions app or your own GitHub
App to the bypass list. `create-pr: "true"` is the alternative that respects
branch protection: it never writes to the protected branch directly.

The action pins its analysis to the branch head it first observes and publishes
with a fast-forward-only ref update. When the branch advances mid-run, the run
skips cleanly with `released=false` instead of releasing a stale commit. With
`expected-head` it fails instead. The one exception needs `create-pr` and
`allow-advanced-base`, which is `false` by default: the run can then still tag a
[merged release when main moves on](#a-merged-release-when-main-moves-on). If
the computed tag already exists, the run skips as well. Run release jobs under a
`concurrency` group regardless. [Concurrency and Races](release/README.md#concurrency-and-races)
has the details for several runs at once.

### GitHub App authentication

To attribute release commits and pull requests to an App instead of
`github-actions[bot]`:

1. Create a GitHub App under your organization and generate a private key.
2. Grant the installation **Contents: Read and write** and **Pull requests:
   Read and write** (used with `create-pr`), plus **Actions: Read and write**
   if you set `dispatch-on-app-token`, then install it on every repository
   that releases. Each run's token is limited to the calling repository and
   to the permissions that run needs.
3. Add the App's numeric ID as the `RELEASE_APP_ID` repository or organization
   variable.
4. Add the private-key PEM as the `RELEASE_APP_PRIVATE_KEY` secret. Never commit
   the PEM or store it in a plain-text variable.
5. Pass `github-app-id` and the `github-app-private-key` secret to the reusable
   workflow below, which mints the installation token with
   `actions/create-github-app-token` and hands it to the action.

App authentication attributes API commits and pull requests to the App;
cryptographic commit signing still requires a separate signing-key policy.
Configure both values together — a half-configured App fails a write run
instead of silently falling back. Reusable dry-run previews use a separate
read-only `github.token` job; they do not read the App key, mint installation
tokens, or validate write credentials. Their dispatch plan assumes valid write
configuration and selects the App policy from the public `github-app-id`.
The `release-token` and default-token paths have the same dispatch policy.

Unlike `GITHUB_TOKEN`, an App token's writes start workflows. The release pull
request it opens runs your `pull_request` CI, and the tag it pushes runs your
`on: push: tags` workflows. The reusable workflow therefore does **not**
dispatch `dispatch-workflows` when the App cut the release, and logs why;
dispatching them as well would run each one twice. Set
`dispatch-on-app-token: true` only for dispatch workflows that have no tag
trigger. The `release-token` and `GITHUB_TOKEN` paths keep dispatching. With
`update-major-alias`, the App also pushes the major alias tag (for example
`v1`), so keep tag filters as specific as `v*.*.*`.

## Release flow

This repository releases itself, and it is a container action, so its runtime
image has to be pinned to an image built from the release being cut. That is
circular in a single pass — `docker.yml` derives version tags from the git tag,
so `ghcr.io/threatflux/github_actions:X.Y.Z` cannot exist before `vX.Y.Z` does.

`auto-release.yml` therefore releases in two phases:

| Phase | Trigger | What it does |
|---|---|---|
| 1 — bump | `CI`, `Security`, and `Docker` all green on the exact main head | Runs the signed image for that head and opens a version-bump PR. The approved merge starts the normal main checks and image build. |
| 2 — tag | All three workflows succeed on the exact main head | Verifies the signed image's source revision and version, then opens a PR for the two runtime pins. After that PR merges, verifies the pinned image again and compares its source tree with the newly tested main head. Tags that reviewed commit and promotes the sealed digest to its version and eligible aliases. |

Consequences worth knowing:

- **The tag ships a runtime that reports its own version.** The tagged tree and
  the image's source differ only in the two Dockerfiles, which do not affect the
  image.
- The automation App opens proposals on dedicated branches so their PR checks
  run normally. Each proposal needs owner review and a normal merge. The two
  pin files are outside the root image's build context. If any other tree entry
  changes before tagging, automation proposes a fresh pin for the new head.
- The confirmed tag promotes the digest already reviewed in the pin PR.
  `release.yml` builds and publishes the release assets from that tag.
- **A committed-but-untagged version is the resumable state.** Phase detection
  reads the manifest version at `main` and checks whether its tag exists, so any
  later run — the weekly cron, a push, or a manual dispatch — finishes a release
  that stalled after phase 1 rather than bumping again. `workflow_dispatch`
  accepts an explicit `phase` to force either half. Only an actual HTTP 404
  means the tag is absent; permission, transport, and server errors stop the
  run. An explicit tag request for an existing version is a no-op before
  publication. The publisher also rechecks tag existence after validation.
- **Both phases require successful CI, Security, and Docker runs on their exact
  current head.** The latest push or manually dispatched run of each workflow
  decides. First attempts are ordered by creation time and reruns by their start
  time, never by completion time. A run still in flight blocks the release, tied
  latest runs must all succeed, and a failed rerun blocks it. CI runs on every
  main push, including documentation-only changes. PR and scheduled runs cannot
  substitute. Both reviewed merges need their own successful checks. The tag
  path also requires the signature, image revision, pin and version proofs.
  Every release call passes the validated SHA as `expected-head`.

The version name in a `FROM name:version@sha256:digest` pin can be prospective:
[BuildKit 0.35.0 resolves image references through containerd](https://github.com/moby/buildkit/blob/v0.35.0/util/imageutil/config.go),
whose [pinned containerd 2.4.2 resolver selects the manifest by digest when present](https://github.com/containerd/containerd/blob/v2.4.2/core/remotes/docker/resolver.go).
The local rewrite therefore keeps the readable version and executes the existing
verified digest before any remote version alias is written. Existing-tag,
manifest-version, and changed-head refusals cannot promote image aliases.

### Recovering a post-tag image publication failure

A Git tag and GitHub Release can exist even when later OCI promotion or workflow
dispatch fails. Recover that exact tagged release with the existing package-write
authorization in `GITHUB_TOKEN`, the authorized account in `GITHUB_ACTOR`, and
`GITHUB_REPOSITORY=ThreatFlux/github_actions`:

```bash
set -euo pipefail
export GITHUB_REPOSITORY=ThreatFlux/github_actions
VERSION=0.7.10  # replace with the already-created release version
TAG="v${VERSION}"
recovery_script="$(mktemp)"
gh api "repos/${GITHUB_REPOSITORY}/contents/scripts/promote_release_image.sh?ref=${TAG}" \
  --jq .content | base64 -d > "${recovery_script}"
VERSION="${VERSION}" bash "${recovery_script}"
gh workflow run release.yml --repo "${GITHUB_REPOSITORY}" --ref "${TAG}" -f version="${VERSION}"
rm -f "${recovery_script}"
```

The helper reads **both runtime pins from that exact Git tag**, requires their
versioned image references and digests to match, verifies the tagged manifest,
digest, and binary version, and repairs the full version alias. It promotes a minor or major alias
only when that release remains newest in the corresponding stable line, then
verifies each written alias resolves to the sealed digest. A missing or divergent
pin fails before registry writes. Supply `EXPECTED_IMAGE` / `EXPECTED_DIGEST` to
add an independent expected-build check; the normal workflow always supplies
both. Dispatching `release.yml` then resumes the native assets/package pipeline
for the already-created tag. A normal Auto Release rerun deliberately leaves an
existing version unchanged; recovery uses its sealed pin instead of current main.

Consumer repositories do not need any of this. The reusable workflow below
releases in a single pass, which is correct for a repository that does not
package its own release into an image it then runs.

## Reusable Auto Release Workflow

Before a writing release, the workflow checks the immutable runtime pin from
its own action checkout and verifies that the binary supports `--expected-head`.
This happens before creating an App token. An unreleased workflow ref whose
runtime still predates the guard refuses writes; consumers should pin the
completed release SHA after its runtime pins have been updated. Read-only dry
runs remain available during that publication cycle.

For Cargo repositories that want the whole release gate — required-workflow
checks, optional GitHub App authentication, and downstream workflow dispatches
— call the reusable workflow instead of wiring the action yourself:

```yaml
name: Auto Release
on:
  push:
    branches: [main]
concurrency:
  group: auto-release-${{ github.ref }}
permissions:
  contents: read
  actions: read
  pull-requests: read
jobs:
  release:
    permissions:
      contents: write
      actions: write
      pull-requests: write
    uses: ThreatFlux/github_actions/.github/workflows/reusable-auto-release.yml@v0 # pin to a SHA in production
    with:
      bump: auto
```

The reusable workflow needs no separate action pin: it checks out and runs the
action at its own commit (`job.workflow_sha`), so the action version always
matches whatever workflow ref you pinned. Its inputs, outputs, and the
`required-workflows` / `dispatch-workflows` gate are documented in
[release/README.md](release/README.md#reusable-workflow-inputs).

### A merged release when main moves on

This section describes the reusable workflow, which sets `allow-advanced-base`
itself on automatic `create-pr` runs. If you call the action or the CLI directly
with `expected-head` and `create-pr`, set `allow-advanced-base` too. Without it
the run fails when main has moved on.

In `create-pr` mode the tag goes on the validated commit: the commit on main
that a run started for and that passed every required workflow. That commit has
to hold the merged version, still untagged, and the version has to cover every
commit since the last release. It is often the commit that merged the release
pull request, but it does not have to be. When a docs commit follows that merge
and its checks finish first, the tag includes the docs commit. The release notes
list such a commit only when the release has no feature, fix or breaking change.
The first run that gets there tags the version, and later runs find it tagged.

To build or verify a release, use the commit that its tag points to
(`git rev-list -n 1 <tag>`), not the merge commit of the release pull request.
The run also prints it as `release commit`.

Main often moves on before the checks finish. The run for the validated commit
then still tags it. From a commit that main has moved past, the run does
nothing else: it opens no pull request, changes no version, and leaves a version
that is too low for its commits to the run for current main. If main went back
to a lower version in the meantime, for example with a revert, the release was
withdrawn and nothing is tagged. That holds even when a later commit brought the
same version back, because it can hold a fix that the older commit lacks; the
run for that commit tags it. A manual run still has to target current main.

To rule out a withdrawn release, the run reads the version at every state of
main after the validated commit. It tags nothing when it can't confirm this,
even if the version is valid:

- more than 100 states of main follow the commit;
- `Cargo.toml` is missing or unreadable in one of them;
- the history of main doesn't lead back to the commit through first parents;
- main moved during each of the three checks that the run makes.

The log says why a version was not tagged. The version then belongs to the run
for current main. Once every required workflow has passed there, that run does
one of these:

- It tags the version on its own commit.
- It opens or updates a release pull request with a higher version, when later
  commits need one.
- It ends without either, when main went back to an earlier version and no commit
  since that release needs a new one.
- It fails, when `Cargo.toml` on current main is missing or unreadable. It
  releases nothing until a commit fixes the file.

To see which one happened, look at the latest runs of the calling workflow, the
tag and the open release pull request:

```bash
gh run list --workflow <calling-workflow>.yml --branch main --limit 5
git ls-remote --tags origin '<tag>'
gh pr list --head automation/release --base main
```

If current main started no such run, for example because of a path filter, the
same holds for the next commit on main that starts every required workflow.

A required workflow that fails or is cancelled on current main no longer ends
in a green run while a merged version waits for its tag. The run fails and
names the version. Rerun the check or merge a fix; the next successful run on
main tags it, or proposes a higher version if newer commits need one. Checks
that are still running are not an error. When main has moved past the commit,
the run only warns if every required workflow also started for current main,
because the run there decides. Check that run instead. If one did not start
there, for example because a path filter skipped it for a docs-only commit, this
run fails.

Two conditions in the calling workflow get in the way of this. Remove them when
you adopt a release that has this behavior:

- a guard that stops when main has moved, because the merged version then stays
  untagged;
- a job condition that requires `github.event.workflow_run.conclusion` to be
  `success`, because a failed check then never reaches the gate. The gate checks
  the conclusion itself.

### Dry runs

`dry-run: true` runs the same analysis as a real release and stops before
anything is written to the repository. To offer it on manual runs only:

```yaml
on:
  workflow_dispatch:
    inputs:
      dry_run:
        type: boolean
        default: false
jobs:
  release:
    uses: ThreatFlux/github_actions/.github/workflows/reusable-auto-release.yml@<sha>
    with:
      # null (any non-dispatch event) == true is false, so only an explicit
      # manual dry run is dry.
      dry-run: ${{ inputs.dry_run == true }}
```

What a dry run does, in either mode:

- **The gate still applies.** Required workflows must have successful latest
  eligible runs for the requested commit. Read-only previews accept push,
  pull-request, and manual-dispatch checks for that exact SHA; a pull-request
  merge preview checks its actual PR head's CI while analyzing manifests
  and lockfiles fetched from the merge revision. Configured write checks must
  be successful main-push runs, and every write must target the exact current
  main SHA. The one exception is an automatic run that tags a
  [merged release when main moves on](#a-merged-release-when-main-moves-on).
  Missing, pending, failed, or potentially truncated required histories stop
  the gate with a diagnostic.
  First attempts are ordered by creation time and reruns by their latest
  attempt start, never by completion time. Any eligible in-flight run or
  ambiguous attempt timestamp blocks the gate; tied latest attempts must all
  succeed.
- **Reads only.** The action reads the default branch (when `base-branch` is
  empty), the base branch head, the tag list, the commits since the highest
  `<tag-prefix>X.Y.Z` tag (the commit list when there is none), and whether
  the candidate tag already exists. Reusable previews use a separate job
  with read-only `github.token` permissions and no write-secret references.
  Only regular Cargo manifests and lockfiles are fetched at the validated
  revision, with their blob identities checked; candidate source, scripts,
  local actions and Git configuration are never checked out in that job.
- **Writes nothing to the repository.** No blob, tree, or commit is created;
  the base branch and the release branch do not move; no pull request is
  opened or edited; no tag, major alias, or GitHub Release is created.
  `Dispatch downstream release workflows` is skipped: it requires
  `released == 'true'`, which a dry run never reports, and it also checks
  `dry-run` directly. Instead, `Show the downstream dispatch plan (dry run)`
  runs in the read-only preview job and logs the policy without running `gh`:
  a public App ID selects the App path; otherwise the release-token/default
  path applies. It assumes valid write credentials instead of validating or
  minting them.
- **Local files only.** The would-be release notes are written to
  `notes-file` (default `release_notes.md`) in the runner workspace, where they
  replace a file already there. Choose another path to keep it. The outputs are
  written to `$GITHUB_OUTPUT`.
- **Outputs.** `released` is `false`; `version` and `tag` carry the would-be
  version and tag (empty when nothing would be released); `release-url`,
  `release-pr-number`, `release-pr-url`, and `release-branch` are empty.
- **Log.** A headline naming what the real run would do and the versions
  (`Dry run: would release <tag> (<manifest version> -> <version>).`, or
  `would propose <tag> in the release pull request` in the last row below),
  a `- next action:` line spelling out the commit, tag, release, or pull
  request the real run would create, one `- would update <file>` line per
  file the release commit would contain, and a closing line confirming
  nothing was written to the repository. When nothing would happen, the log
  gives the reason instead (`No release needed: ...` or
  `Skipped release: tag <tag> already exists ...`).
- **Failures.** Repository and version-analysis failures, including the
  manifest-behind-tag check below, still apply. A preview does not validate
  credentials or prove write permissions. The smoke workflow probes actual
  App authentication separately on trusted main: missing configuration is
  reported explicitly, while partial configuration or token/probe failure
  fails the smoke run. PR and manual feature previews cannot access that key.

What the computed version means depends on the mode:

| Mode | Repository state | Version a dry run reports | What the real run would do |
|---|---|---|---|
| either | Manifest version is lower than the highest tag | None: the run fails with `Cargo.toml version <manifest> is lower than the latest release tag <tag>` | Nothing; it fails the same way |
| push (`create-pr: false`) | Any other state | Manifest version bumped by the strongest conventional commit since the highest tag (or by `bump`) | Commit the manifest and lockfile rewrite to the base branch (fast-forward only), create the annotated tag (and move the major alias forward when enabled and possible), publish the GitHub Release, and run `dispatch-workflows` |
| `create-pr: true` | An untagged manifest version covers the commits since the highest tag, or this is the first release | The existing manifest version | Tag the validated commit, publish its GitHub Release, and run `dispatch-workflows` |
| `create-pr: true` | Later commits require a larger bump than the untagged manifest version | The corrected version computed from the highest tag, with a higher open proposal retained in automatic mode | Open or refresh a release pull request and wait for it to merge |
| `create-pr: true` | Manifest version equals the highest tag | The version computed from the manifest, with a higher open proposal retained in automatic mode | Open or refresh a release pull request and wait for it to merge |

Automatic previews read the open release proposal when computing the version
to report. They write release notes and outputs locally.

The first row fails closed because the range starts at the highest tag while
the bump starts from the manifest: a manifest behind that tag would propose a
version at or below one already tagged, and every later run would propose it
again. Set `Cargo.toml` to the highest tag's version, or delete the tag if it
was created by mistake, then re-run.

## Reusable Crate Chain Workflow

[`reusable-crate-chain.yml`](.github/workflows/reusable-crate-chain.yml) moves a
repository to new versions of the ThreatFlux crates it uses once they are live on
crates.io. [docs/CRATE_CHAIN.md](docs/CRATE_CHAIN.md) has its inputs, an example,
and the update order it belongs to.

## Reusable Vendored Crates Workflow

[`reusable-vendored-crates.yml`](.github/workflows/reusable-vendored-crates.yml)
opens an issue when a crate that a repository vendors can go back to its
upstream release. [docs/VENDORED_CRATES.md](docs/VENDORED_CRATES.md) has the
record it reads and an example.

## Migrating to the Unified Action

This repository used to ship two actions. It now ships one; `release/` is
deprecated.

| Before | After |
|---|---|
| `uses: ThreatFlux/github_actions/release@v0` | `uses: ThreatFlux/github_actions@v0` plus `command: release` |
| `uses: ThreatFlux/github_actions@v0` (maintainer) | unchanged, but state `command:` explicitly — it defaults to `pin` |

Every `release/` input keeps its name and default on the unified action, and
every `release/` output is unchanged, so migrating is the two-line edit above.

Pin the unified action to `v0.7.0` or newer. `v0.6.0` and earlier pin a runtime
image that ignores most inputs, including `create-pr`: `command: release` with
`create-pr: "true"` would then publish directly instead of opening a pull request.

### Deprecation timeline

`ThreatFlux/github_actions/release@<ref>` still works and still takes the same
inputs, but it is deprecated as of the unified action and will be **removed in
the next major version**. New workflows should use `command: release` on the
root action; existing ones have the whole `v0` line to migrate.

## Development

```bash
make dev-setup
make ci
```

Development and CI use the toolchain in [`rust-toolchain.toml`](rust-toolchain.toml).
The minimum supported Rust version is `rust-version` in [`Cargo.toml`](Cargo.toml).

- [CONTRIBUTING.md](CONTRIBUTING.md): development setup and pull request guidelines
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): module layout and design decisions
- [docs/README.md](docs/README.md): all documentation

## Security

Report vulnerabilities privately; see [SECURITY.md](SECURITY.md).

## License

This project is licensed under the [MIT License](LICENSE).

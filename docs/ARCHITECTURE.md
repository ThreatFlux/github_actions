# Architecture

`github-actions-maintainer` is structured as a small Rust library plus a thin CLI wrapper.

## Current Feature Set

- `pin`: scans workflow YAML files for `uses:` references that point at GitHub-hosted actions
- resolves each floating ref such as `actions/checkout@v4` to the commit SHA GitHub currently serves for that ref
- rewrites the workflow to `owner/repo[/path]@<sha>  # <original-ref>`
- `update`: resolves the latest release tag, or newest tag as a fallback, then rewrites workflows to that version and SHA
- `status`: reports current tracked version versus latest upstream version without modifying files
- `status` / `update --version-pins`: checks versions declared in a TOML file against GitHub releases, tags or crates.io, and optionally an apt repository
- `policy`: reports explicit Bash/Python script usage and baseline workflow policy findings without modifying files
- `release`: computes the next version from conventional commits, then publishes the release commit, tag, and GitHub Release, or stages them on a release pull request
- one container action (root `action.yml`) exposes all five commands through its `command` input
- remote PR mode: stages updated workflow content into GitHub blobs, trees, commits, branch refs, and a pull request. This publishing goes through the API only, without shelling out to `git`. Planning cargo updates before it uses local programs where they are installed: `git ls-files` reads which lockfiles the checkout tracks, and `cargo metadata` and `cargo update` read the workspace and resolve the dependencies in a temporary copy. Neither changes a project file of the checkout. Cargo can write its caches to its home directory, also if that is in the checkout

That keeps the original intent visible while making the executed dependency immutable.

## Module Layout

- `src/github.rs`, `src/github_source.rs`: blocking GitHub API client used to resolve refs, discover latest releases, retry through rate limits, and perform remote repository mutations (branches, tags, commits, releases)
- `src/workflow.rs`: workflow discovery, `uses:` scanning, and line-oriented rewrites
- `src/model.rs`: shared domain types for scanned actions, script findings, policy findings, and rewrite reports
- `src/pinning.rs`: orchestration layer for conservative pinning of the existing ref
- `src/policy.rs`: read-only workflow policy and script-usage scanning
- `src/update.rs`: version-aware update and status orchestration
- `src/cargo.rs`: Cargo manifest scanning and registry-backed dependency updates
- `src/lockfiles.rs`: refreshes `Cargo.lock` files with `cargo` in a private copy of the checkout, and plans which of them a pull request contains
- `src/checkout_copy.rs`: makes that copy, with the updated manifests
- `src/tracked_files.rs`: asks `git` which files of the checkout it tracks and which are missing
- `src/base_files.rs`: compares the files that an update was built from with the base branch, before a branch is created
- `src/resolver.rs`: runs `cargo` for that copy, and stops if a dependency leads back to a manifest in the checkout
- `src/package_sources.rs`: reads the packages in a `vendor` directory or local registry of the checkout, and compares them with the base branch
- `src/cargo_configuration.rs`: finds the patches, overrides and package sources that the Cargo configuration names for the checkout and the copy, and stops if they are not the same
- `src/crates_io.rs`: blocking crates.io API client with retry handling
- `src/version_pins.rs`, `src/version_pin_config.rs`, `src/version_pins_cli.rs`: declared version pins: configuration, lookup, comparison and rewrites
- `src/apt.rs`: read-only apt package index lookup
- `src/conventional.rs`: conventional-commit classification and semver bump computation
- `src/versioning.rs`, `src/versioning_nested.rs`: release version rewriting across workspace manifests, `Cargo.lock`, and separately locked consumers such as `fuzz/`
- `src/release_cli.rs`: arguments and outputs of the `release` command
- `src/release.rs`: release orchestration — commit range analysis, race-guarded commits and release pull requests, the major alias, and notes generation
- `src/release_publication.rs`: creates the version tag and then its GitHub Release, and keeps two runs or a lost answer from publishing a version twice. A run that stops between the two leaves a tag without a release, which needs manual recovery
- `src/remote.rs`: remote branch, commit, and pull request publishing for update mode
- `src/input_env.rs`: normalizes the container action's `INPUT_<NAME>` variables and empty flag values before clap parses the command line
- `src/main.rs`: Clap-based CLI entrypoint

The Python and shell files in `scripts/` belong to the workflows, not to the CLI. Their unit tests are the `test_*.py` files next to them (`make script-tests`).

## Container Image

The CLI works through HTTP APIs and needs no native libraries. The only programs it runs are `cargo`, to refresh lockfiles for cargo updates, and `git`, to tell which lockfiles a pull request may update. The image has neither, so there a cargo update pull request leaves the lockfiles as they are and says so. The root `Dockerfile` therefore builds a fully static musl binary and ships only it, a static `tini`, CA certificates and account data on `distroless/static`. That keeps glibc, the GCC runtime and zlib, and their advisories, out of the image. The build links Alpine's maintained `libc.a` instead of the older copy bundled with Rust, and fails if the result has a dynamic dependency. `docker.yml` fails on a Trivy finding of any severity, fixed or not.

The image runs as uid 65532. `runtime/Dockerfile` and `release/Dockerfile` pin a published image by digest and switch to root, because GitHub mounts the workspace and the command files with the runner's ownership.

## Intentional Boundaries

- `pin` pins the ref already present in the workflow.
- `update` intentionally upgrades to the latest release or tag instead of preserving the existing major.
- `update --create-pr` computes changes locally first, then publishes them through the GitHub API.
- Local actions, Docker actions, and dynamic matrix expressions are skipped by the pinning and update commands.
- `policy` is read-only and intentionally line-oriented, so it can run without mutating repository workflows.
- Rewrites are line-oriented to preserve the rest of the workflow file exactly.

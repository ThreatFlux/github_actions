# Releasing

<!--
  RELEASING.md — What makes this document good:

  This is a maintainer runbook for cutting releases. It removes guesswork from
  a high-stakes, infrequent operation and prevents "only Alice knows how to
  release" situations.

  Best practices:
  - Write as a numbered checklist a maintainer can follow step-by-step.
  - Include pre-release validation steps (CI green, changelog updated, etc.).
  - Document both the automated path and the manual fallback.
  - State which secrets / permissions are required and who holds them.
  - Explain what happens after the release (crates.io, Docker, GitHub Release).
  - Write a runbook, not a tutorial.

  Standard name: RELEASING.md (root or docs/)
  When to include: Any project with a release workflow or published artifacts.
-->

## Automated Release (default)

Releases are driven by [Conventional Commits](https://www.conventionalcommits.org/). The [self-release workflow](../README.md#release-flow) advances after CI, Security, and Docker pass for the exact `main` commit.

1. Review and merge the version-bump PR for `Cargo.toml` and `Cargo.lock`. A comment on it shows `--version` before and after. Chore- and docs-only changes do not normally warrant a bump.
2. Review and merge the PR pinning both container action Dockerfiles to the signed runtime built for that version.
3. After validation on `main`, automation creates the `v*` tag and GitHub Release, moves the major alias forward, and promotes the verified runtime digest.
   If the alias can't move forward, the release still succeeds and the run shows a warning. The [recovery steps](../release/README.md#recover-a-tag-without-a-release) say when it is safe to move it by hand.
4. Automation explicitly dispatches `release.yml` on the new tag to build and publish the release assets.

A manual `auto-release.yml` dispatch with a `version_bump` choice can propose a release when no commit qualifies. Both PRs use the usual review rules.
If commits added during review require a larger pending version, the tag phase
stops. Dispatch the bump phase to propose the corrected version, then repeat
the normal review steps.

## Manual Release

Use this when the automated flow is insufficient (e.g., pre-release versions). The release commit must be on `main`: `release.yml` refuses any other source, so a release branch cannot be released from directly. While `main` holds a pre-release version, automated release runs fail.

### Pre-flight

1. Ensure `main` is green:
   ```bash
   make ci
   ```
2. Update `docs/CHANGELOG.md` — move items from `[Unreleased]` to a new version header.
3. Bump the version in `Cargo.toml` and refresh `Cargo.lock` (`cargo check`).
4. Commit on a feature branch and merge through the usual owner review:
   ```bash
   git add Cargo.toml Cargo.lock docs/CHANGELOG.md
   git commit -m "chore: release v1.2.3"
   ```
5. Set `RELEASE_SHA` to the reviewed PR's merge commit SHA from GitHub. Verify
   that commit is on the current `main` history and tag it explicitly:
   ```bash
   git fetch origin main &&
     git merge-base --is-ancestor "$RELEASE_SHA" origin/main &&
     git tag v1.2.3 "$RELEASE_SHA" &&
     git push origin refs/tags/v1.2.3
   ```

### What Happens Next

The `v*` tag triggers `release.yml`:

| Step | Artifact |
|------|----------|
| Build | Linux x86_64 (gnu and musl), Linux aarch64, macOS arm64, macOS x86_64, Windows x86_64 |
| Package | `.tar.gz` (Unix) and `.zip` (Windows) holding the binary, each with a `.sha256` checksum file |
| SBOM | CycloneDX release SBOM (`github-actions-maintainer-v<version>.cdx.json`) |
| Publish | crates.io through [trusted publishing](https://crates.io/docs/trusted-publishing) (OIDC); a publish failure fails the run |
| GitHub Release | Archives, checksums and SBOM attached |

When `release.yml` is dispatched with a `source_ref`, that branch, tag or full commit SHA must be in the history of `main`; anything else is refused.

The `docker.yml` workflow also triggers on the tag, producing:

| Step | Artifact |
|------|----------|
| Build | Multi-arch Docker image |
| Scan | Trivy vulnerability scan of both architectures; any finding fails the run and the image stays unsigned |
| Sign | Cosign image signature |
| SBOM | SPDX image SBOM (workflow artifact) |
| Push | `ghcr.io/threatflux/<image>:<tag>`; also `docker.io/<namespace>/<image>:<tag>`, signed the same way, only when Docker Hub publishing is turned on ([Docker Hub publishing](#docker-hub-publishing)) |

### Required Permissions

| Credential | Holder | Purpose |
|------------|--------|---------|
| `GITHUB_TOKEN` | Automatic | Release assets, GHCR push |
| `DOCKERHUB_USERNAME`, `DOCKERHUB_TOKEN` (optional) | Docker Hub namespace owners | Docker Hub login and push, used only when the `RUST_TEMPLATE_PUBLISH_DOCKERHUB` variable is `true`. The variable is unset by default, so nothing is pushed to Docker Hub |
| crates.io trusted publisher (owner `ThreatFlux`, repository `github_actions`, workflow `release.yml`, environment `crates-io`) | crates.io crate owners | The publish job exchanges its OIDC token (`id-token: write`) for a short-lived crates.io token through `rust-lang/crates-io-auth-action`; no registry token secret exists |

The `crates-io` environment only admits `v*` tags, so a real `release.yml` run must be dispatched on the tag (`gh workflow run release.yml --ref vX.Y.Z -f version=X.Y.Z`), which is what `auto-release.yml` does. That restriction is a repository setting, not a file, so another repository that copies this workflow has to create the environment itself; see [Setting up crates.io trusted publishing](#setting-up-cratesio-trusted-publishing).

### Rehearsal

`gh workflow run release.yml -f version=<Cargo.toml version> -f source_ref=main -f dry_run=true` builds every target, generates the SBOM, and runs `cargo publish --dry-run`. It creates no tag or GitHub Release and attaches no release assets (the build and SBOM workflow artifacts are still kept for 5 days for inspection), skips the `crates-io` environment, and never authenticates to crates.io.

### Rollback

If a release is defective:

1. Delete the GitHub Release (draft state or full delete).
2. Leave the Git tag in place. While `Cargo.toml` still holds 1.2.3, automation takes an untagged version for an unfinished release, and would tag and publish the defective one again.
3. Yank from crates.io if published: `cargo yank --version 1.2.3 github-actions-maintainer`
4. Merge the fix as a `fix:` commit. Automation then proposes the next patch version. After a defective pre-release it cannot, because automated runs fail while `main` holds a pre-release version: set the next version in the fix by hand and release it with the [Manual Release](#manual-release) steps.

### Setting up crates.io trusted publishing

`github-actions-maintainer` is already set up. For another repository that uses this `release.yml`, do all four steps once per repository (and step 2 onward per crate):

1. **Create the `crates-io` environment and limit it to release tags.** The publish job runs in the `crates-io` environment, and the trusted publisher you add in step 3 only accepts OIDC tokens issued for that environment. GitHub creates an environment that a workflow references on first use, but without any protection rules, so create it first. In **Settings → Environments → New environment**, name it `crates-io`. Under **Deployment branches and tags**, choose **Selected branches and tags** and add a single **tag** rule `v*`, with no branch rule. Or, with `gh`:

   ```bash
   gh api -X PUT repos/OWNER/REPO/environments/crates-io \
     -F 'deployment_branch_policy[protected_branches]=false' \
     -F 'deployment_branch_policy[custom_branch_policies]=true'
   gh api -X POST repos/OWNER/REPO/environments/crates-io/deployment-branch-policies \
     -f name='v*' -f type=tag
   ```

   Only workflow runs on a `v*` tag can then enter the environment. `auto-release.yml` dispatches `release.yml` on the new tag, so releases keep working, while a run started from a branch cannot obtain a token crates.io accepts.
2. **Publish each new crate's first version by hand.** crates.io accepts a trusted publisher only for a crate that already exists, so trusted publishing cannot create a crate. On crates.io, create an API token with the `publish-new` scope, limited to the exact names of the crates you are publishing and a short expiry. Work from a clean checkout of the commit to release, and keep the token out of every step that compiles code. A verifying `cargo publish` builds the packaged crate, which runs the build scripts of the crate and its dependencies, and any of them could read a token in the environment and claim the still-unregistered name first. So verify without the token, then hand it to Cargo for one upload that compiles nothing, the same split `release.yml` makes between its `verify-crates` and `publish` jobs:

   ```bash
   (
     set -e
     unset CARGO_REGISTRY_TOKEN
     cargo publish --dry-run --locked
     printf 'crates.io token: ' >&2
     read -rs CARGO_REGISTRY_TOKEN
     echo >&2
     export CARGO_REGISTRY_TOKEN
     cargo publish --locked --no-verify
   )
   ```

   The block runs as one subshell, in Bash or Zsh:
   - It unsets any `CARGO_REGISTRY_TOKEN` the shell already exports, so the dry run's build scripts see no token at all.
   - `set -e` stops it if the dry run fails, before the token is asked for, so a crate that failed verification is never uploaded.
   - The shell reads the whole block before running it, so pasted lines cannot end up as the token. Paste the token at the prompt; it is not echoed or saved in shell history.
   - `--no-verify` uploads without compiling, so no build script runs while the token is set.
   - The token exists only inside the subshell and is gone when the block ends, even after a failure. It never goes through `cargo login`, which would save it to `~/.cargo/credentials.toml`.

   For a workspace, pass `-p <crate>` once per crate to both `cargo publish` commands; Cargo verifies and uploads them together in dependency order. Do not change the checkout between the two commands. Cargo refuses to publish uncommitted changes, so the upload contains what the dry run verified. The split keeps the token away from build scripts, but it does not undo anything an earlier build already did as your user. If you do not trust the dependency tree, run the dry run in a throwaway container, just as `release.yml` verifies on a separate runner. Delete the token on crates.io afterwards, and never store it as a GitHub secret. `release.yml` skips a version crates.io already serves, so publishing the current version by hand does not make the next release fail.
3. **Add the trusted publisher.** In the crate's settings on crates.io, add a GitHub trusted publisher with your owner, your repository, workflow `release.yml`, and environment `crates-io`. The environment must match, or crates.io refuses the token exchange.
4. **Require trusted publishing.** Once a release has published through the trusted publisher, turn on **Require trusted publishing** in the crate's crates.io settings. API tokens can then no longer publish it.

Until steps 1 to 3 are done for every crate, set `RUST_TEMPLATE_PUBLISH_CRATES=false` so releases do not fail on the publish job.

### Docker Hub publishing

`docker.yml` publishes to GHCR (`ghcr.io/<owner>/<repo>`), which is the primary registry: its images are signed with cosign (keyless) and get an SBOM. Docker Hub publishing is off by default. It stays off unless the repository or organization variable `RUST_TEMPLATE_PUBLISH_DOCKERHUB` is exactly `true`. While it is off, the Docker Hub steps are skipped, so no step that runs reads the Docker Hub secrets and no `docker.io` tag is generated. Images already on Docker Hub are left as they are.

To turn it back on:

1. **Make sure the Docker Hub repository exists.** The workflow pushes to `docker.io/<namespace>/<repo>`: `<repo>` is the lowercased GitHub repository name, and `<namespace>` defaults to `threatflux` (change it with the `RUST_TEMPLATE_DOCKERHUB_NAMESPACE` variable). An organization access token can only be limited to repositories that already exist, and creating a repository needs the organization-level repository-create permission, which the publishing token should not have. So a Docker Hub organization owner, or a member allowed to create repositories, creates `<namespace>/<repo>` first.
2. **Create a Docker Hub access token that can push only where it needs to.** Prefer an organization access token (Docker Team or Business plan): in Docker Home, select the organization, then **Identity & auth → Access tokens → Generate access token**. Set an expiration date, add only the repositories this workflow pushes to, and give each one the image push permission (read and write; push includes pull), not delete. A personal access token (**Account settings → Personal access tokens**) cannot be limited to repositories; if you have to use one, choose **Read & Write**, never a scope that includes delete.
3. **Store the credentials as GitHub secrets.** Set `DOCKERHUB_TOKEN` to the token and `DOCKERHUB_USERNAME` to the name it logs in with (the organization name for an organization access token, otherwise the Docker Hub user). Use organization secrets limited to the repositories that publish, or repository secrets:

   ```bash
   gh secret set DOCKERHUB_USERNAME --repo OWNER/REPO
   gh secret set DOCKERHUB_TOKEN --repo OWNER/REPO   # paste the token at the prompt
   ```

4. **Turn the switch on.** `gh variable set RUST_TEMPLATE_PUBLISH_DOCKERHUB --body true --repo OWNER/REPO` (or as an organization variable for every repository that sees it). Delete the variable, or set it to anything other than `true`, to turn Docker Hub publishing off again.

From the next run that pushes (a push to `main`, a version tag, the weekly schedule or a manual dispatch), `docker.yml` logs in to Docker Hub and pushes the same multi-arch digest to `docker.io/<namespace>/<repo>`, with the same tags it gives GHCR. For `main` and version tags, the `Sign Container` job then signs the Docker Hub copy as well, with the same keyless identity as the GHCR one. Pull requests never push. If the variable is `true` but either secret is missing, the run logs a warning and publishes to GHCR only. In this repository, `auto-release.yml` adds the release version tags to an already published image, and it does that on GHCR only.

Verify a Docker Hub image the same way as a GHCR one. The Docker Hub namespace and the GitHub owner can differ: the certificate identity names the GitHub repository that ran `docker.yml`, spelled as GitHub spells it (for this repository, `ThreatFlux/github_actions`).

```bash
cosign verify docker.io/<namespace>/<repo>:latest \
  --certificate-identity-regexp '^https://github\.com/<github-owner>/<github-repo>/\.github/workflows/docker\.yml@refs/(heads/main|tags/v.+)$' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com
```

# ThreatFlux Auto Release Action (deprecated)

> **Deprecated.** This sub-action has been folded into the root action. Use
> `ThreatFlux/github_actions@v0` with `command: release` instead. It has every
> input and output of this action, and newer ones. See
> [Migrating to the Unified Action](../README.md#migrating-to-the-unified-action)
> in the root README.
>
> `ThreatFlux/github_actions/release@<ref>` keeps working for the whole `v0`
> line and will be removed in the next major version. The rest of this document
> is retained for existing users.

Automatic Cargo releases on merge to main: bump the version from
[Conventional Commits](https://www.conventionalcommits.org/), rewrite
`Cargo.toml`/`Cargo.lock`, and create the release commit, tag, and GitHub
Release with generated notes — entirely through the GitHub REST API. No `git`,
`gh`, or `cargo` binaries run at release time, and the action starts in
seconds because it pulls a prebuilt image instead of compiling from source.

## Quick Start

Native consumers with immutable releases can set `draft-release: true` only
after pinning a qualified central release and runtime that support it. The
default stays `false`. `released=true` then means a draft object was created;
`release-draft=true` does not certify native assets or publication. The native
workflow must verify the exact source and full expected asset inventory before
explicitly publishing the draft. See the root README for existing-tag, retry
and immutable-release recovery boundaries.

Reusable workflow (recommended):

```yaml
name: Auto Release
on:
  workflow_run:
    workflows: [CI, Security]
    types: [completed]
    branches: [main]
  workflow_dispatch:
concurrency:
  group: auto-release-${{ github.ref }}
  cancel-in-progress: false

permissions:
  contents: read
  actions: read
  pull-requests: read
jobs:
  release:
    permissions:
      contents: write
      actions: write # required when dispatch-workflows is used
      pull-requests: write # required when create-pr is true
    uses: ThreatFlux/github_actions/.github/workflows/reusable-auto-release.yml@v0 # pin to a SHA in production
    with:
      bump: auto
      required-workflows: CI,Security
      dispatch-workflows: release.yml,docker.yml
      dispatch-version-workflow: release.yml
      # Optional: authenticate release commits/PRs as an installed GitHub App.
      # The App's tag push starts release.yml and docker.yml (on: push: tags)
      # by itself, so dispatch-workflows are not dispatched on that path.
      github-app-id: ${{ vars.RELEASE_APP_ID }}
    secrets:
      github-app-private-key: ${{ secrets.RELEASE_APP_PRIVATE_KEY }}
      # release-token: ${{ secrets.RELEASE_TOKEN }}   # optional PAT/App token fallback
```

Raw action:

```yaml
name: Auto Release
on:
  push:
    branches: [main]
concurrency:
  group: auto-release-${{ github.ref }}
  cancel-in-progress: false
permissions:
  contents: write
  pull-requests: write # required when create-pr is true
jobs:
  release:
    runs-on: ubuntu-latest
    if: "!startsWith(github.event.head_commit.message, 'chore: release')"
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
        with:
          persist-credentials: false
      - id: release
        uses: ThreatFlux/github_actions/release@v0 # pin to a SHA in production
        with:
          token: ${{ secrets.GITHUB_TOKEN }}
      - if: steps.release.outputs.released == 'true'
        run: echo "Released ${{ steps.release.outputs.tag }} -> ${{ steps.release.outputs.release-url }}"
```

Merges whose commits are only `chore:`/`docs:`/etc. produce no release — the
action exits successfully with `released=false`. That no-op is also what stops
release commits from triggering an endless release loop.

## Automated release pull requests

Set `create-pr: true` to stage the version update on the reserved
`automation/release` branch and create or refresh one pull request against the
base branch:

```yaml
- uses: ThreatFlux/github_actions/release@<pinned-sha>
  with:
    token: ${{ secrets.GITHUB_TOKEN }}
    create-pr: true
    release-branch: automation/release
```

PR mode requires `contents: write` and `pull-requests: write`. It moves that
automation-owned branch forward to a proposal built on the analyzed base, never
by force, then opens or updates the matching pull request. If the base has moved
past the one GitHub recorded for the open pull request, the run closes it and
opens a replacement. A run that proposes a version tags and publishes nothing:
`released` is `false`, and the `release-pr-number`, `release-pr-url` and
`release-branch` outputs name the pull request. After it merges, the next run on
the base branch tags the version and publishes its GitHub Release, or proposes a
higher version if later commits need one.

### A dated changelog section

Set `changelog-file` (for example `CHANGELOG.md`) to release the changelog with
the version. The release commit or pull request then holds a
`## [X.Y.Z] - YYYY-MM-DD` section, so reviewers see it and a tag workflow can
take the release notes from it.

- The entries under `## [Unreleased]` move into the section. Empty it of entries
  that older versions already released before you set this input.
- Without any entry, the section lists the commits of the release, as the
  release notes do. Empty subheadings, comments and a line like `Nothing yet.`
  are not entries.
- A section for the version that already has a date keeps it and its text. One
  without a date gets it in place of a word like `TBD` or an unfinished date
  like `2027-01-xx`, and the other links and emphasis in its heading stay as
  written. A section that is there, with or without a date, decides what the
  version holds: entries under `## [Unreleased]` stay there for a later version.
  One without date and entries lists the commits, in place of a line like
  `Nothing yet.`
- When no commit of the release has a type that the notes list, such as `feat:`
  or `fix:`, and nobody wrote an entry, the section says so.
- When a merged version was too low for its changes and never got a tag, the
  entries of its section go to the version that replaces it, and the comparison
  starts at the last tag. If nobody wrote about the later commits, the section
  lists all commits above these entries. Entries without a subheading get
  `### Changed` where they would be read as part of another one. All this also
  completes a section for that version that already has a date, which it keeps.
- A heading starts with its version: `1.2.3`, `v1.2.3`, the tag or `Version 1.2.3`,
  with or without brackets. Others, such as `my-cli 1.2.3`, are not recognized.
- Entries under any other version stay there, with or without a date, for example
  under a planned one. Only those of a version after the last tag and up to the
  merged version move, as described above.
- Without an `Unreleased` section, the new one goes above the heading of the
  newest earlier version, whatever the level of that heading is.
- Only `##` headings of the document itself are sections, not those in a quote, a
  list, a code block or a comment. Another version below a smaller heading, such
  as `### 1.0.1`, is no part of the section above it.
- A `[Unreleased]: …/compare/vA.B.C...HEAD` link moves to the new version, and
  the version gets its own comparison link, which starts at the last tag. That
  needs a last tag, and a heading with the version in brackets and no address, as
  in `[1.2.3]`.

The date is the day, in UTC, on which this version was first proposed on the same
base commit. When the base branch moves on, the next run proposes the release
again, and the date can change. A run that proposes a release fails when the file
is missing; one that tags a merged release does not need it. Nor does it change
the file, so date the section yourself for a first release, or when you set the
version by hand. The reusable workflow's dry run does not show this change.

The root action (`ThreatFlux/github_actions` with `command: release`) and the
reusable workflow `reusable-auto-release.yml` have this input. The deprecated
`release` sub-action in the example above does not. GitHub only warns about an
unknown input, so that action releases without a changelog section.

The input needs a runtime image that knows `--changelog-file`. Images up to 0.9.1
do not. With one of those, the root action and the reusable workflow stop before
they write anything.

### Before and after pictures

A version change shows in `--version` and in banners, which a diff of
`Cargo.toml` does not. Let the release pull request show them:

```yaml
    permissions:
      actions: write
      contents: write
      pull-requests: write
    uses: ThreatFlux/github_actions/.github/workflows/reusable-auto-release.yml@<sha>
    with:
      create-pr: true
      release-pictures: |
        my-cli --version
        my-cli serve --port 0
      release-pictures-build: --package my-cli --features cli
```

After the run opens or refreshes the pull request, it builds the commit before
the release and the release commit, runs each command on both, and puts a
**Before** and an **After** picture in one comment, with the same output as text
and the exact commits. Each commit is built from a clean checkout into a target
folder of its own. A new commit on the pull request gets new pictures.

- Give one to ten commands. Lines that are empty or start with `#` do not count.
  Any other number, or a line that is no such command, fails the run.
- Each build and each command has home and temporary folders of its own. What one
  writes to a fixed path elsewhere, such as `/tmp/my-cli.pid`, the next one sees.
- Each command starts with the name of a binary that the build makes, not of an
  example or a test. It runs without a shell in empty folders of its own, with
  no settings, keys or input. One that keeps running, such as a server, is
  stopped like with Ctrl+C after ten seconds. Do not give one that puts itself in
  the background: it can outlive its turn and disturb the next one. Nor can one
  run here that needs a dynamic library that the repository builds.
- Long output is shortened, and a note says so. Every command and how it ended
  stay visible.
- The programs are built and run in a job of their own. That job has no secret,
  and no step that runs repository code sees its read-only token. A second job
  with a write token draws the recorded text and never runs repository code.
- The pictures are stored in the repository under `refs/release-pictures/`, not
  on a branch. They add nothing to the release commit, start no workflow, and a
  normal clone does not fetch them.
- The pictures show a command's exit code, also when it is not 0. When a package
  cannot be installed, or the build fails or makes no such program, the comment
  says that the pictures are missing and links the run. The pull request stays as
  it is and the run stays green with a warning.
- The run ends only after both builds. If the caller has a `concurrency` group,
  as in the [Quick Start](#quick-start), later runs wait that long. Add
  `queue: max` to the group, so that none of them is replaced while it waits.

The release job of that workflow asks for all three permissions, also without
`dispatch-workflows`. To add pictures to a release pull request that another
tool opens, call
[`reusable-release-pictures.yml`](../.github/workflows/reusable-release-pictures.yml)
yourself. It requires three inputs: `pull-request` with the number, `head` with
the commit, and `commands` with what `release-pictures` holds above. `build` and
`packages` are optional. It only runs when a workflow calls it, so call it again
for each new commit of the pull request. **Before** is the first parent of `head`,
so keep the release in a single commit: after a second one, **Before** already has
the version change. This one needs only `contents: write` and
`pull-requests: write`.

## Reusable workflow inputs

The reusable workflow keeps consumer files small while retaining the common
release safeguards. `required-workflows` is a comma-separated list of workflow
names whose latest eligible runs must succeed for the exact requested commit.
Read-only previews accept push, pull-request, and manual-dispatch checks. A
pull-request merge preview gates on the actual PR head's CI and analyzes the
immutable merge candidate. The same candidate SHA binds commit history, local
Cargo data and the proposed rewrite map. Candidate code and Git configuration
are never executed. Real releases still require exact-current-main validation,
with one exception: with `create-pr`, an automatic run tags a merged release on
the commit that passed its checks even when main has moved on since. See
[A merged release when main moves on](../README.md#a-merged-release-when-main-moves-on).
A queued manual write request fails if main advanced or its required checks are
not successful; it does not report an unperformed requested bump as a green skip.

| Input | Default | Description |
|---|---|---|
| `bump` | `auto` | `auto`, `major`, `minor`, or `patch`. |
| `release-on-dependency-change` | `false` | With `bump: auto`, release at least a patch when a requirement that the published crate ships changed since the last tag. Lockfile-only and development updates release nothing. Needs `create-pr`. |
| `pre-v1-breaking-minor` | `false` | Use a minor bump for breaking changes while the major version is zero. |
| `tag-prefix` | `v` | Prefix for release tags. |
| `update-major-alias` | `false` | Also move the major alias tag forward. One that can't move forward stays with a warning on the run. |
| `notes-file` | `release_notes.md` | Where generated release notes are written, also on dry runs. Replaces a file that is already there. |
| `create-pr` | `false` | Create or update a release pull request instead of publishing directly. |
| `release-branch` | `automation/release` | Automation-owned branch; must be `automation/release` or start with `automation/release/`. |
| `draft-release` | `false` | Create a draft release that the caller completes and publishes. |
| `dry-run` | `false` | Report the would-be release without writing anything to the repository. The notes still go to `notes-file`. See [Dry runs](../README.md#dry-runs). |
| `required-workflows` | empty | Comma-separated workflow names that must pass for the target commit. |
| `changelog-file` | empty | Changelog that gets a [dated section](#a-dated-changelog-section) for the new version. |
| `release-pictures` | empty | Commands to [show before and after](#before-and-after-pictures) on the release pull request, one per line. Needs `create-pr`. |
| `release-pictures-build` | empty | Extra `cargo build --locked` arguments for those programs, without `--target-dir`. |
| `release-pictures-packages` | empty | Space-separated Ubuntu packages that this build needs on top of the runner image. |
| `dispatch-workflows` | empty | Comma-separated workflow files to dispatch on the new tag. |
| `dispatch-version-workflow` | empty | The one of those workflow files that takes the released version as a `version` input. |
| `dispatch-on-app-token` | `false` | Also dispatch when the GitHub App token cut the release. Leave `false` when those workflows trigger on `push: tags`, or they run twice. |
| `github-app-id` | empty | App ID or client ID; needs the `github-app-private-key` secret. |

Both secrets, `github-app-private-key` and `release-token`, are optional. The
outputs are those [listed below](#outputs) except `notes-file`, plus
`analysis-sha`, the commit a dry run analyzed.

Whether `dispatch-workflows` run depends on the token that cut the release
(`scripts/dispatch_release_workflows.py` makes the decision and is unit tested):

| Release token | Tag push starts `on: push: tags` workflows | `dispatch-workflows` |
|---|---|---|
| GitHub App (`github-app-id` + `github-app-private-key`) | Yes | Skipped, with a notice saying why, unless `dispatch-on-app-token: true` |
| `release-token` secret | Depends on the token | Dispatched; leave `dispatch-workflows` empty if this token's tags already trigger them |
| Default `GITHUB_TOKEN` | No | Dispatched on the new tag |

### GitHub App authentication

To configure App authentication for a repository:

1. Create a GitHub App under your organization (or use an existing App) and
   generate a private key.
2. Grant the App installation repository permissions: **Contents: Read and
   write**, **Pull requests: Read and write** (for `create-pr`), and, only if
   you set `dispatch-on-app-token`, **Actions: Read and write**. Install the
   App on every repository that will call this workflow.
3. Add the App's numeric ID as the repository or organization variable
   `RELEASE_APP_ID`.
4. Add the downloaded private-key PEM as the repository or organization secret
   `RELEASE_APP_PRIVATE_KEY`. Never commit the PEM or put it in a plain-text
   variable.
5. Pass both values to the reusable workflow as shown in Quick Start. Keep the
   caller's job permissions sufficient for the called workflow.

The reusable workflow mints an installation token with
`actions/create-github-app-token`, limited to the calling repository with
`contents: write`, plus `pull-requests: write` when `create-pr` is set and
`actions: write` when `dispatch-on-app-token` is set. The release commit, the
release-branch update, the release pull request, the tag, and the GitHub
Release are all written with that token, so the release pull request starts
the repository's CI and the tag starts its tag workflows. If the App is not
configured, the workflow falls back to `release-token` and finally the default
`GITHUB_TOKEN`. This authenticates and attributes API commits and PRs to the
App; cryptographic commit signing still requires a separate signing-key policy
on the repository.

Reusable dry-run previews execute in a separate job with read-only
`github.token` permissions. They do not read write secrets, mint an App token,
or validate write credentials. Only regular Cargo manifests and lockfiles
are fetched at the validated revision and checked against their blob IDs;
candidate source, scripts, local actions and Git configuration are not
checked out. The plan-only dispatch step assumes complete
write configuration and selects the App policy from the public `github-app-id`;
the `release-token` and default `GITHUB_TOKEN` paths share a dispatch policy.
Only real write runs validate the configured App pair and use its token.

The preview first checks that the immutable action runtime supports
`--analysis-sha`, then requires its returned `analysis-sha` to equal the
requested candidate. An older runtime fails instead of silently reporting
moving-main analysis. To bootstrap a runtime change, maintainers can manually
dispatch this repository's Docker workflow on a reviewed `codex/` branch with
`candidate-runtime: true` and its exact `candidate-source-sha`. The source and
both dispatch actors are verified before publishing only a full-source-SHA
candidate tag. Both architecture checks, SBOM generation and digest signing
must pass before pinning that candidate digest for PR validation. Candidate
publication does not move normal or base-image aliases, publish a stable
package, or invoke release handoff. The normal main release still performs
its version bump, runtime sealing and immutable stable publication.

The App token is scoped to the current repository. Rotate the private key by
replacing the secret and revoke old keys in the App settings; for the
ThreatFlux `threatflux-automation` App,
[docs/SECRETS-ROTATION.md](../docs/SECRETS-ROTATION.md) has the runbook and
`scripts/rotate-automation-app-key.sh` does the rotation.

[`reusable-release-smoke.yml`](../.github/workflows/reusable-release-smoke.yml)
dry-runs the default-token policy on pull requests and also the public App-ID
policy on non-PR runs. Both previews use read-only tokens and receive no App
key. A separate job probes actual App authentication only for non-PR runs on
`refs/heads/main`, without checking out candidate code or passing its token
to either preview. It requests the existing repository-scoped Contents-write
installation token and uses it only for installation/repository reads. Missing
both App settings produces an explicit notice; partial configuration or any
token/probe failure fails the smoke run. Manual feature runs
skip this credential probe. Validate the App ID, installation, and secret
before enabling real writes in a protected release workflow.

## How Versions Are Computed

Commits since the latest `<tag-prefix>X.Y.Z` tag are classified by their
subject line:

| Commit | Bump |
|---|---|
| `feat!: ...`, `refactor(core)!: ...`, or a `BREAKING CHANGE:` footer | major |
| `feat: ...` | minor |
| `fix: ...` | patch |
| anything else | no release |

The strongest match wins. The bump applies to the version in `Cargo.toml`
(`[package].version`, falling back to `[workspace.package].version`), and the
rewrite covers workspace member manifests, internal dependency version pins,
and `Cargo.lock` entries for workspace packages. Merge commits are ignored,
except that with `create-pr` a breaking-change marker on one counts.
`bump: major|minor|patch` forces a release when no commit qualifies.

The run fails before computing anything when the manifest version is lower
than the highest tag (for example `Cargo.toml` at 0.5.4 next to a `v0.7.5`
tag). Bumping from that manifest would propose a version at or below one that
is already tagged, and because the range never moves past the highest tag,
every later run would propose it again. Set the manifest version to the
highest tag's version, or delete the tag if it was created by mistake, then
re-run. Dry runs fail the same way.

## Inputs

These are the inputs of the action. The reusable workflow has [its own](#reusable-workflow-inputs).

| Input | Default | Description |
|---|---|---|
| `token` | `${{ github.token }}` | Token used for analysis and release creation. Analysis needs read access; writes need `contents: write`. |
| `owner` / `repo-name` | from `GITHUB_REPOSITORY` | Target repository coordinates. |
| `repo` | `.` | Path to the checked-out repository (source of `Cargo.toml`). |
| `base-branch` | repository default branch | Branch to release from. |
| `bump` | `auto` | `auto`, `major`, `minor`, or `patch`. |
| `tag-prefix` | `v` | Prefix for release tags. |
| `update-major-alias` | `false` | Also move the moving major alias tag (for example `v1`) to the release commit. It only moves forward: an alias on a later commit stays, and one that cannot move stays with a warning on the run. |
| `notes-file` | `release_notes.md` | Where generated release notes are written, also on dry runs. Replaces a file that is already there. |
| `commit-message` | `chore: release v{version}` | Release commit message template. |
| `create-pr` | `false` | Create or update an automated release pull request instead of publishing directly. |
| `draft-release` | `false` | Create an unpublished draft object for a separate verified native-asset publication step. |
| `release-branch` | `automation/release` | Automation-owned branch; must be `automation/release` or start with `automation/release/`. |
| `dry-run` | `false` | Analyze and report the would-be version and tag without writing anything to the repository. The notes still go to `notes-file`. See [Dry runs](../README.md#dry-runs) for what each mode computes. |

## Outputs

| Output | Description |
|---|---|
| `released` | `true` when this run created a release, otherwise `false`. Also `true` for an unpublished draft, so check `release-draft` too before you treat the release as published. |
| `version` | Version the run worked out, without the tag prefix. Also set on dry runs, release pull requests, skips and unpublished drafts. This run published it only when `released` is `true` and `release-draft` is `false`. |
| `tag` | Tag name for that version. Also set when the run released nothing, so check `released` first. |
| `release-url` | URL of the created GitHub Release or unpublished draft; empty unless `released`. |
| `release-draft` | True only for a newly created unpublished draft; does not mean native assets are complete. |
| `release-pr-number` | Number of the created or updated automated release pull request. |
| `release-pr-url` | URL of the created or updated automated release pull request. |
| `release-branch` | Branch used for the automated release pull request. |
| `notes-file` | Path to the generated notes file, empty when no notes were generated. |

## Tokens and Downstream Pipelines

GitHub suppresses workflow triggers for events created with the default
`GITHUB_TOKEN`: the tag this action creates will **not** start your
tag-triggered (`on: push: tags:`) workflows. Pick one of:

1. **Same-workflow chaining (no extra secrets):** run follow-on jobs in the
   same workflow gated on `needs.release.outputs.released == 'true'`, or
   dispatch tag pipelines explicitly — `workflow_dispatch` is exempt from the
   suppression rule:

   ```yaml
   - if: steps.release.outputs.released == 'true'
     env:
       GH_TOKEN: ${{ github.token }}
     run: gh workflow run release.yml --ref "${{ steps.release.outputs.tag }}"
   ```

   The dispatching job needs `permissions: actions: write`. With
   `draft-release`, `released` is also `true` for an unpublished draft. A job
   that announces or uses the published release must also check
   `release-draft != 'true'`.

2. **GitHub App or PAT token:** pass it as `token` and the created tag
   triggers `on: push: tags:` workflows natively.

3. **No downstream pipelines:** the default `GITHUB_TOKEN` is all you need.

## Branch Protection

The action pushes the release commit directly to the base branch
(fast-forward only). On a protected branch, add a bypass for the identity the
token represents — for rulesets, add the GitHub Actions app (or your GitHub
App) to the bypass list, or set `create-pr: true` to
[release through a pull request](#automated-release-pull-requests). With the
default `GITHUB_TOKEN`, that needs **Allow GitHub Actions to create and approve
pull requests** turned on in the repository's Actions settings; a GitHub App
token or PAT with write access to pull requests does not. The run that opens the
pull request tags nothing. After the merge, the next run on the base branch tags
the version. In the reusable workflow that is a run for a commit that holds the
version and passed its checks
([which commit gets the tag](../README.md#a-merged-release-when-main-moves-on)).
The raw action example in Quick Start skips a push whose head commit starts with
`chore: release`. If your release merges do, remove that condition, or the tag
waits for the next other push.

## Concurrency and Races

Run the job under a `concurrency` group (see Quick Start). Independently of
that, the action pins its analysis to the branch head it first observes and
publishes with a fast-forward-only ref update. A guarded `expected-head`
request fails if the branch advances mid-run, unless `create-pr` and the root
action's `allow-advanced-base` are both set and the run only tags a merged
release; legacy unguarded calls retain
their `released=false` race result. A manual workflow request also fails when
its queued source is stale or its required checks are not successful. An
already-existing computed tag remains an idempotent skip, without editing the
existing release. That includes a tag for the same merged version that another
run puts on an earlier or later commit of the same line of history while this
one checks. A tag that appears on the same commit can also be this run's own, so
it is handled as described next.

When GitHub refuses the tag, but exactly that tag is there, a run cannot tell
whether only the answer to its own request was lost or another run for the same
commit was first. This holds for a merged version and for a version commit that
the run has just made. GitHub allows one published release for a tag, so the
release decides:

- The run that gets to publish the release reports `released=true`. With
  `update-major-alias` it then also moves the alias, unless the alias cannot move
  forward, so `released=true` does not mean that the alias moved.
- Every other run skips with `released=false`.
- Each published release ends with a hidden comment that names its run. A run
  whose release request went through, although the answer was lost, recognizes
  its own release by it and finishes.
- With `draft-release`, the run stops with an error in both cases, because
  GitHub allows several drafts for one tag.
- When the answer to the draft request itself is a server error, a timeout or
  cut off, the run stops too and does not send the request again.

For a merged version, a different annotated tag object on the same commit is
always another run's tag, and this run skips.

### Recover a tag without a release

A run that skips or stops can leave a tag whose GitHub Release you do not see.
It can still be coming from another run, or exist as a draft, which only people
with write access see. The steps below avoid a second one. Encode special
characters of a tag in the request paths, for example `release%231.2.3` for
`release#1.2.3`.

1. Wait until no release run is active for the version.
2. List the releases of the tag, drafts included:

   ```bash
   gh api --paginate "repos/<owner>/<repo>/releases" \
     --jq '.[] | select(.tag_name == "<tag>") | [.html_url, .draft] | @tsv'
   ```

3. Check whether a newer version came out in the meantime:

   ```bash
   gh release view --json tagName --jq .tagName
   ```

   If it did, the version you recover is an older one. Then add `--latest=false`
   to each command in step 4, or GitHub may show the older version as the latest.
4. Continue with the release that is there. If there are two drafts, keep one.
   Create one only if there is none. Add `--draft` when the workflow uses
   `draft-release`:

   ```bash
   gh release create <tag> --verify-tag [--draft] [--latest=false]
   ```

   A draft does not keep the latest setting. So decide again when you publish it,
   after its assets are complete:

   ```bash
   gh release edit <tag> --draft=false [--latest=false]
   ```

5. If the workflow uses `update-major-alias`, the alias may only move forward, as
   in the action. Find out how it relates to the recovered commit:

   ```bash
   commit="$(gh api "repos/<owner>/<repo>/commits/<tag>" --jq .sha)"
   gh api "repos/<owner>/<repo>/compare/refs%2Ftags%2F<alias>...${commit}" --jq .status
   ```

   - `ahead`: the alias is on an ancestor of the commit. Advance it. GitHub
     refuses the update if the alias has moved past the commit since:

     ```bash
     gh api -X PATCH "repos/<owner>/<repo>/git/refs/tags/<alias>" \
       -f sha="${commit}" -F force=false
     ```

   - `identical`, `behind` or `diverged`: leave the alias alone.
   - Not found: create the alias, but only if the first command prints nothing:

     ```bash
     git ls-remote "https://github.com/<owner>/<repo>" "refs/tags/<alias>"
     gh api "repos/<owner>/<repo>/git/refs" \
       -f ref="refs/tags/<alias>" -f sha="${commit}"
     ```

6. Start the jobs that wait for `released=true`, where your workflow has them. A
   rerun of the release finds the tag and skips.

## Pinning This Action

Pin by commit SHA with a version comment, consistent with how this repository
pins its own actions:

```yaml
uses: ThreatFlux/github_actions/release@<40-char-sha> # vX.Y.Z
```

The moving `v0` (later `v1`) alias tag is maintained by this repository's own
release automation and is the convenience alternative. It only moves forward, and
a release can succeed without moving it. To be sure that you run a given fix,
see [Supported Versions](../SECURITY.md#supported-versions).

The reusable workflow needs no separate action pin: it checks out and runs the
root action (with `command: release`) at its own commit (`job.workflow_sha`),
so the action version always matches whatever workflow ref you pinned.

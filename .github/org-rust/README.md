# Organization Rust policy

This control plane proposes Rust compiler updates through ordinary pull requests.
The reviewed [policy](policy.json) contains the stable compiler's official channel
checksum/release metadata, four official Rust image variants with both Linux
architectures, and exact maintained-field adapters for 21 public Rust repositories.
Every repository outside this public allowlist is denied by default. Repository
names, IDs and metadata discovered outside that allowlist are never published.

It changes only Rust compiler and image references in the maintained files. It does
not touch documentation, other tool versions, or the publisher pins in the
repositories.

## Discovery and rollout

[Policy Discovery](../workflows/org-rust-policy.yml) runs daily at 08:23 UTC. It reads the official stable
channel and its SHA256 sidecar, confirms the stable GitHub release, and resolves
each official image index, both architecture manifests and their configuration
digests. Missing images, different compiler metadata, wrong architectures and
digest/size mismatches stop the proposal. A same-compiler official image rebuild
may propose new image digests when the compiler metadata stays exactly unchanged.
When it finds a newer compiler or image and `writes_enabled` is true, the scheduled
run opens a PR that updates the policy. That PR must merge before any target
repository can be updated. Its merge starts a read-only rollout plan; operators
explicitly dispatch a pilot subset and, after reviewing its hosted results, the
remaining targets.
While `writes_enabled` is false, the run opens no PR. If it finds a newer compiler
or a rebuilt image, it shows a warning that says which, and keeps the proposed
policy in the `org-rust-discovery` artifact, so a maintainer can open the policy PR.

[Rust Rollout](../workflows/org-rust-rollout.yml) emits a read-only plan containing
actual repository IDs, current default-branch commits/trees, selected old/new blob
identities and precise proposed bytes. It accepts `organization` (currently only
`ThreatFlux`), an optional comma-separated subset of public allowlist repository
names, and `dry_run` (default true). It also plans every Monday at 09:41 UTC. The plan job uses only the read-only
`GITHUB_TOKEN`; it never mints the App key or checks out or executes target code.
The source plan's `complete` field describes verified repository inputs and
proposed bytes. Its separate `installed_capability.status` stays `UNVERIFIED`:
read-only planning does not query private App metadata or claim permission grants.

Each declared adapter binds one value span to its exact literal context and
workflow field/job scope. Only those spans change. Compiler and image references
are updated together; a FROM tag and its index digest form one image span.
Accepted previous states (`accepted_states`) let the same adapters move a repository
that is several versions behind and recognize repeated runs. Cargo `rust-version`, MSRV, beta/nightly, vendor,
legacy, fuzz and historical fixture inputs are preserved. A missing/ambiguous
context, changed file mode or unrecognized newer selector stops the rollout
instead of guessing. Layout changes require a reviewed adapter change.
A context that includes a neighbouring action writes its commit pin as
`@@ACTION_PIN@@`. That matches any full 40-character commit and its comment, so
routine action updates don't stop the rollout. A tag or a short commit still
does, and the pin itself is never rewritten. `@@OPTIONAL_COMMENT_LINES@@` skips
whole comment lines, so a selector stays bound to the key above it when a note
between them changes. `@@OPTIONAL_NIGHTLY_BRANCH@@` accepts a dated nightly in a
matrix selector, or none, while the rest of the expression must match.

## Credentials

Credentialed execution runs only from reviewed, exact-current `main`. The existing
`TF_AUTOMATION_APP_ID` variable and `TF_AUTOMATION_APP_PRIVATE_KEY` secret mint
tokens through the pinned `actions/create-github-app-token` action. Each rollout
token is restricted to one selected public repository and explicitly requests
Contents write, Pull requests write and Metadata read. Workflows write is
requested only when the actual proposed paths include `.github/workflows/`;
providing the explicit permission map prevents inherited broad App permissions.
Before minting, the trusted job binds the resolved App variable to either the
reviewed numeric App ID or its exact nonsecret client-ID mapping in the policy.
After a successful mint, the writer verifies the pinned JWT-authenticated
action's App slug and positive installation ID and reads the token's exact
one-repository installation scope. It does not call the private App-profile
endpoint with a read-only or installation token. The completed pinned action's
explicit permission request, together with provider/scope readback, is the
installed-capability evidence; a profile alone cannot grant that evidence.
Policy-discovery PRs request no workflow permission and are scoped only here.

Compiler updates change workflow files, so the App needs the Workflows write
repository permission, approved for the installation. Without it they are blocked.
This program never changes App permissions, organization settings or token scopes
itself. To check the grant, dispatch Rust Rollout on `main` with a representative public subset and
`probe_workflows_permission: true`. The separate probe must successfully mint a
token explicitly requesting Workflows write and complete the provider/scope/source
readback. It creates no commits, refs, tags or PRs. A failed mint remains a blocker.

## Rolling out a new compiler

1. Review and merge the policy PR that discovery opened. The merge starts a
   read-only plan; policy pushes and scheduled runs never write to other
   repositories.
2. Review the plan in the `org-rust-plan` artifact. A repository is a no-op
   only when its compiler version and every maintained image digest match the
   target. After an image rebuild, a repository with the current compiler shows
   as a change only if one of its maintained image references needs the new
   digest.
3. Dispatch Rust Rollout on `main` with `dry_run: false` and `repositories` set to a
   representative library and SDK. Review their diffs and full hosted results.
4. Dispatch it again for the remaining repositories, or with `repositories` empty
   for the whole allowlist. A repeated run changes nothing where an unchanged proposal is
   already open or merged.
5. Update version numbers in the repositories' documentation by hand, where any are
   left.

Set `writes_enabled` to false in a policy PR to stop both workflows from writing.

## Branch ownership, signing and recovery

Target branches use `codex/org-rust-<version>-<policy-hash>`. Central policy
proposals use `codex/org-rust-policy-<version>-<policy-hash>`. They never share the
package-release or explicit manual-version namespaces. The writer creates
[GitHub-signed commits](https://docs.github.com/en/graphql/reference/commits#createcommitonbranch)
with `expectedHeadOid`, then verifies the App author, signature, exact source
parent and entire resulting file tree (paths, modes and blob IDs) before opening
a PR. It rechecks default and proposal heads and never force-updates main,
self-approves, merges, bypasses protections or changes publication conventions.

An identical existing App-owned, verified, exact-base proposal is reused without
mutation. A human-owned branch, changed proposal, advanced base, concurrent head
movement or older pending toolchain proposal stops for maintainer review. If a
network failure leaves a bot branch without a PR, the writer preserves it and
reports the collision. A maintainer must inspect its commit/parent/tree and
recover it through normal policy; the updater does not force-reset or delete it.

Both target PR checks and post-merge release/no-release behavior stay owned by
each repository. A generated PR is a proposal, not evidence of successful CI or
publication. The workflows retain source-bound JSON reports as artifacts. Run the
regression suite with
`python3 -m unittest discover -s .github/org-rust/tests -p 'test_*.py'`.

Primary boundaries: [GitHub App permissions](https://docs.github.com/en/rest/authentication/permissions-required-for-github-apps),
[official Docker CDN allowlist](https://docs.docker.com/desktop/enterprise/allow-list/).
GitHub/channel redirects are rejected. Official public Docker config-blob
redirects are restricted to the Docker CDN, strip authorization/cookies, and
still require the expected immutable SHA256 and byte size.

# Vendored crates

A vendored crate is a copy of an upstream crate that a repository keeps because the published one lacks something: a fix, a newer dependency
or a smaller dependency tree. Each copy is work to maintain, so the repository records why it exists and what would let it go.
`reusable-vendored-crates.yml` compares that record with crates.io and opens one issue when a copy can be dropped.

## The record

Write one entry for each vendored crate in `.github/vendored-crates.toml`. A crate can have only one entry, even if the repository holds
copies of two versions:

```toml
schema = 1

[[crate]]
name = "oauth2"
version = "5.0.0"                    # the upstream release that was copied
path = "src/mcp/oauth_protocol"      # a file or directory in this repository
reason = "Releases before 6 depend on chrono, which this crate avoids."
drop-when = [
  { dependency = "chrono", absent = true },
  { crate = "oauth2-reqwest", dependency = "oauth2", allows = [">=6"] },
]
```

Every condition in `drop-when` has to hold for the newest stable release of the crate. Prereleases and yanked versions never count.

| Condition | Holds when the newest stable release |
| --- | --- |
| `{ dependency = "chrono", absent = true }` | does not need the dependency. An optional or development dependency does not count as needed. |
| `{ dependency = "wasmtime", allows = [">=48.0.12, <49", ">=50.0.5"] }` | does not use the dependency, or the newest stable version that it accepts matches one of these requirements. |
| `{ file = "src/router.rs", lacks = "has_paginated: AtomicBool" }` | has this source file, and the regular expression does not match in it. |
| `{ file = "src/router.rs", contains = "tools_paginated" }` | has this source file, and the regular expression matches in it. |
| `{ release = ">=6" }` | has a matching version. Use it only when upstream has said which version has the fix. |

Write each name as crates.io spells it. The run fails for a name that crates.io does not list. Add `crate = "other"` to a
condition to ask it of another crate, such as a companion that has to follow.

- `allows` looks at what the requirement admits, not at its lower bound. A patched release of the dependency can make the copy unnecessary
  without any new release of the crate itself. It takes the newest stable version that the requirement accepts. It doesn't read your
  `Cargo.lock` or the other requirements in your build, and either can hold an older version. After the switch, run `cargo update` for the
  dependency and check the version in your own lockfile.
- Choose a source pattern that only the defect or the fix has. When upstream moves the file, the condition does not hold, and the run says so.

## Calling the workflow

```yaml
name: Vendored Crates
on:
  schedule:
    - cron: "23 7 * * 1"
  workflow_dispatch:
permissions:
  contents: read
jobs:
  check:
    permissions:
      contents: read
      issues: write
    uses: ThreatFlux/github_actions/.github/workflows/reusable-vendored-crates.yml@v0 # pin to a SHA in production
```

It has no inputs and needs no secret.

## What it reports

Each run lists every copy, and what upstream still lacks, in its job summary. An issue is opened only for a copy that can go:

- There is one issue for each crate. Later runs edit it and do not add comments. If two runs right after each other open a second one, the next run
  closes the older.
- Close the issue to keep the copy. It is reopened when a newer release qualifies.
- It is closed when the entry leaves the record, or when the newest release no longer qualifies. It is reopened when that changes back.

The run fails when a lookup fails, when the record is unclear or names a path that is gone, and when a crate without an entry is:

- taken from Git by a manifest, or
- replaced by a path, Git or another registry through `[patch]` or `[replace]`, in a manifest or in
  the `.cargo/config.toml` or `.cargo/config` that Cargo uses, merged with the files that it includes and the configuration of the folders
  above.

It reads every manifest in the repository except those inside a recorded copy and in directories named `.git`, `target` or `node_modules`.

- A `[patch]` or `[replace]` that Cargo ignores, because its manifest is not the workspace root, also needs an entry, or can be removed.
- A patch with only a version takes the published crate from crates.io, in place of another registry or Git. Nothing is vendored there, so it
  needs no entry.
- The `paths` setting of Cargo's configuration is refused, because it does not name the crate.

An issue means that the recorded conditions hold, not that the switch is tested. Build and run the full tests with the published crate. Then
remove the copy and its entry in the same pull request.

When that was the last entry, leave the file with only `schema = 1` and keep the workflow until it has run once more on the default branch.
That run closes the open issue, and you can start it by hand. Then remove the workflow and the file. If you remove them at once instead, close
the issue yourself, because no later run can.

To try a record before it is merged, run the check from a checkout of this repository. It needs no token. Python 3.15 reads
everything that Cargo does. Python 3.11 to 3.14 stop at a manifest that uses TOML 1.1, such as an inline table over several lines:

```bash
python3 -I scripts/vendored_crates.py check --root /path/to/repository --results /tmp/vendored.json
```

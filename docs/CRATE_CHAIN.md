# Crate update order

Crates that other ThreatFlux repositories depend on are updated and released first. The repositories that use them follow.

| Group | Repositories | Uses |
| --- | --- | --- |
| 1 | threatflux-string-analysis, threatflux-binary-analysis, threatflux-threat-detection | no ThreatFlux crate |
| 1 | FluxEncrypt | no ThreatFlux crate |
| 2 | file-scanner | the first three |
| 2 | threatflux-atlassian | `fluxencrypt` |

Every other repository neither uses a ThreatFlux crate nor is used by one, so it can update at any time.

1. **Monday 06:00 UTC:** Dependabot opens group 1's routine updates.
2. **Release:** when a merged update changed a requirement that the crate publishes, `release-on-dependency-change` proposes at least a patch
   release. A lockfile-only update releases nothing, because it cannot reach the crates that depend on it.
   Name every published crate in `workspace.members`: the release moves the version of those crates only, not of one that is a member just
   because another crate depends on its path.
3. **Chain:** group 2 runs `reusable-crate-chain.yml` every three hours. Once a new version is on crates.io, and no other listed crate is
   part-way through a release, it opens one pull request. A release that stalls holds the others back for at most `max-wait-hours`.
4. **Friday 06:00 UTC:** Dependabot opens group 2's other routine updates.

Security updates do not follow these days: Dependabot opens them when an advisory is published. To move group 2 to a fixed crate at once, run its
Crate Chain workflow by hand with a wait of 0.

Closing a chain pull request without merging it skips the versions it proposed. The next version of each crate is proposed again.
An update that needs a skipped version is held until a version you have not skipped can be used. The other updates go ahead without it.

When a repository starts to use another ThreatFlux crate, add that crate to its `upstreams` list and to the table above.

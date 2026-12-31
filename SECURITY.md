# Security Policy

This repository ships security tooling and workflow hardening logic, so reports should stay private until maintainers can validate and remediate them.

## Supported Versions

Security fixes go into the latest release. A workflow pinned to a full commit has to be updated to receive a fix.

The moving `v0` tag normally moves to each new release. It only moves forward, and a release can succeed without moving it. If you use `v0` and rely on a fix, check which commit it resolves to:

```bash
git ls-remote https://github.com/ThreatFlux/github_actions 'refs/tags/v0' 'refs/tags/vX.Y.Z' 'refs/tags/vX.Y.Z^{}'
```

- Use the version that contains the fix for `vX.Y.Z` in both places.
- The commit of that version is on the line that ends in `^{}`. If there is no such line, the tag is lightweight and its commit is on the `refs/tags/vX.Y.Z` line.
- If `v0` shows the same commit, your workflow gets the fix.
- If it shows another commit, pin the full commit of the fixed version or a later one.

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues.**

### How to Report

1. **GitHub Security Advisories**: Use the repository Security tab to report privately.
2. **Maintainer contact**: If advisories are not available, coordinate through a private maintainer channel for the repository.

### What to Include

- Type of vulnerability
- Full paths of affected source files
- Location of affected code (tag, branch, commit, or direct URL)
- Step-by-step reproduction instructions
- Proof-of-concept or exploit code if possible
- Impact assessment

### Response Timeline

- **Initial Response**: Within 48 hours
- **Status Update**: Within 5 business days
- **Resolution Target**: Within 90 days

## Operational Safeguards

- GitHub workflow rewrites keep the original ref in comments so version intent remains visible.
- Remote PR mode validates token permissions before attempting branch, commit, or pull request creation.
- GitHub API calls retry on rate limits, transient network failures, and server-side failures with bounded backoff.
- The request that creates a draft release is the exception, because GitHub would accept a second draft. It is retried only after a rate limit or a failed connection.
- After a server error or a timeout, that draft may exist already, so the run stops. See [how to recover](release/README.md#recover-a-tag-without-a-release).
- Unauthenticated callers receive a clear error when public API rate limits are exhausted.

### Safe Harbor

We consider security research conducted in good faith to be authorized. We will not pursue legal action against researchers who:

- Make good faith efforts to avoid privacy violations
- Avoid data destruction or service disruption
- Report vulnerabilities promptly
- Allow reasonable time for remediation before disclosure

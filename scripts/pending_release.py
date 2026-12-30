#!/usr/bin/env python3
"""Print the version a commit holds that was merged but never tagged.

A release pull request lands its version on main, and a later run tags it.
Until then the version is pending. The gate asks for it in two places: a
pending version on a commit that main has moved past can still be tagged, and a
pending version whose checks failed must not end in a green run.

The manifest is read as data from the checked-out commit. Prints nothing when
no version is pending. This matches how the release tool decides: the manifest
is ahead of the highest stable tag, and its own tag does not exist.
"""

from __future__ import annotations

import argparse
import re

# B404: gh runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import sys
import tomllib
from pathlib import Path

NUMBER = r"(0|[1-9]\d*)"
VERSION = re.compile(rf"{NUMBER}\.{NUMBER}\.{NUMBER}(-[0-9A-Za-z.-]+)?(?:\+[0-9A-Za-z.-]+)?")
REPOSITORY = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
PREFIX = re.compile(r"[A-Za-z0-9_./-]*")


class PendingError(RuntimeError):
    """The tags could not be read, so nothing can be said about the version."""


def precedence(version: str) -> tuple[int, int, int, bool] | None:
    """Return a key that orders a version against stable ones, or None if it is not one."""
    match = VERSION.fullmatch(version)
    if match is None:
        return None
    major, minor, patch, prerelease = match.groups()
    return int(major), int(minor), int(patch), prerelease is None


def manifest_version(root: Path) -> str | None:
    """Return the version the release tool would read, or None if there is none to read."""
    try:
        top = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    for table in (top.get("package"), (top.get("workspace") or {}).get("package")):
        if isinstance(table, dict) and isinstance(table.get("version"), str):
            return table["version"]
    return None


def release_tags(repository: str, prefix: str) -> set[str]:
    """Return the names of every tag that starts with the release prefix."""
    result = subprocess.run(  # nosec B603 B607: fixed executable, validated arguments, no shell
        ["gh", "api", "--paginate", f"repos/{repository}/git/matching-refs/tags/{prefix}", "--jq", ".[].ref"],
        capture_output=True, text=True, check=False,
    )
    if result.returncode != 0:
        raise PendingError(f"could not list release tags: {result.stderr.strip()}")
    return {line.removeprefix("refs/tags/") for line in result.stdout.split()}


def pending(version: str | None, tags: set[str], prefix: str) -> str:
    """Return the version when it is ahead of every stable tag and not tagged itself."""
    current = precedence(version) if version else None
    if version is None or current is None or f"{prefix}{version}" in tags:
        return ""
    stable = [key for tag in tags if (key := precedence(tag.removeprefix(prefix))) and key[3]]
    return version if not stable or current > max(stable) else ""


def main() -> int:
    """Print the pending version for the gate."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--repository", required=True)
    parser.add_argument("--tag-prefix", default="v")
    arguments = parser.parse_args()
    if not REPOSITORY.fullmatch(arguments.repository) or not PREFIX.fullmatch(arguments.tag_prefix):
        parser.error("invalid repository or tag prefix")
    version = manifest_version(arguments.repo)
    if version is None:
        return 0
    try:
        tags = release_tags(arguments.repository, arguments.tag_prefix)
    except PendingError as error:
        print(error, file=sys.stderr)
        return 1
    if found := pending(version, tags, arguments.tag_prefix):
        print(found)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

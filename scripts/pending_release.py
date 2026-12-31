#!/usr/bin/env python3
"""Print the version a commit holds that was merged but never tagged.

A release pull request lands its version on main, and a later run tags it.
Until then the version is pending. The gate asks for it in two places: a
pending version on a commit that main has moved past can still be tagged, and a
pending version whose checks failed must not end in a green run.

The manifest is read as data from the checked-out commit. Prints nothing when
no version is pending, which includes a repository without a manifest or whose
manifest names no version. This matches how the release tool decides: the
manifest is ahead of the highest version tag, and its own tag does not exist.
A manifest or tag list that cannot be read is an error, never "not pending".
"""

from __future__ import annotations

import argparse
import re

# B404: gh runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import sys
import tomllib
import urllib.parse
from pathlib import Path

NUMBER = r"(0|[1-9][0-9]*)"
PRERELEASE = r"(?:0|[1-9][0-9]*|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(
    rf"{NUMBER}\.{NUMBER}\.{NUMBER}(?:-({PRERELEASE}(?:\.{PRERELEASE})*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
)
# The release tool keeps each of the three numbers in an unsigned 64-bit integer
# and does not take a tag beyond that for a version.
LARGEST_NUMBER = 2**64 - 1
REPOSITORY = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


class PendingError(RuntimeError):
    """The manifest or the tags could not be read, so nothing can be said about the version."""


def identifiers(text: str) -> tuple[tuple[int, int, int, str], ...]:
    """Order dot-separated identifiers: numbers by value and below words, a longer list last."""
    return tuple((0, int(part), len(part), "") if part.isdigit() else (1, 0, 0, part) for part in text.split("."))


def precedence(version: str) -> tuple | None:
    """Return a key that orders versions as the release tool does, or None if this is not one.

    The tool compares with Rust's semver crate, which also orders build metadata.
    """
    match = VERSION.fullmatch(version)
    if match is None:
        return None
    prerelease, build = match.group(4, 5)
    numbers = tuple(int(number) for number in match.group(1, 2, 3))
    if max(numbers) > LARGEST_NUMBER:
        return None
    return (
        numbers,
        (0, identifiers(prerelease)) if prerelease else (1, ()),
        identifiers(build) if build else (),
    )


def manifest_version(root: Path) -> str | None:
    """Return the version the release tool would read, or None if the repository names none."""
    try:
        top = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8-sig"))
    except FileNotFoundError:
        return None
    except (OSError, ValueError) as error:
        raise PendingError(f"could not read Cargo.toml: {error}") from error
    workspace = top.get("workspace")
    tables = (top.get("package"), workspace.get("package") if isinstance(workspace, dict) else None)
    named = [table["version"] for table in tables if isinstance(table, dict) and "version" in table]
    if not named:
        return None
    version = next((value for value in named if isinstance(value, str)), None)
    if version is None or precedence(version) is None:
        raise PendingError(f"could not read the version in Cargo.toml: {named[0] if version is None else version!r}")
    return version


def release_tags(repository: str, prefix: str) -> set[str]:
    """Return the names of every tag that starts with the release prefix."""
    encoded = urllib.parse.quote(prefix, safe="/")
    result = subprocess.run(  # nosec B603 B607: fixed executable, encoded arguments, no shell
        ["gh", "api", "--paginate", f"repos/{repository}/git/matching-refs/tags/{encoded}", "--jq", ".[].ref"],
        capture_output=True, text=True, check=False,
    )
    if result.returncode != 0:
        raise PendingError(f"could not list release tags: {result.stderr.strip()}")
    # Git allows other Unicode white space in a tag name, so split only on newlines.
    return {line.removeprefix("refs/tags/") for line in result.stdout.split("\n") if line}


def pending(version: str | None, tags: set[str], prefix: str) -> str:
    """Return the version when it is ahead of every version tag and not tagged itself."""
    current = precedence(version) if version else None
    if version is None or current is None or f"{prefix}{version}" in tags:
        return ""
    names = (tag.removeprefix(prefix) for tag in tags if tag.startswith(prefix))
    released = [key for name in names if (key := precedence(name))]
    return version if not released or current > max(released) else ""


def main() -> int:
    """Print the pending version for the gate."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--repository", required=True)
    parser.add_argument("--tag-prefix", default="v")
    arguments = parser.parse_args()
    if not REPOSITORY.fullmatch(arguments.repository):
        parser.error("invalid repository")
    # The release tool takes a blank input as not given and uses its default.
    prefix = arguments.tag_prefix if arguments.tag_prefix.strip() else parser.get_default("tag_prefix")
    try:
        version = manifest_version(arguments.repo)
        if version is None:
            return 0
        tags = release_tags(arguments.repository, prefix)
    except PendingError as error:
        print(error, file=sys.stderr)
        return 1
    if found := pending(version, tags, prefix):
        print(found)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

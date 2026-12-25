#!/usr/bin/env python3
"""Decide whether a dependency update in a library crate needs its own release.

Dependabot commits are ``chore(deps)`` or ``deps(deps)``, which never cut a
release. That is right for a lockfile-only update: a published library ships
its requirements, and every consumer resolves its own lockfile. It is wrong
when the update changed a requirement in ``Cargo.toml``, because the crates
that depend on this one cannot see the change until it is published.

The gate asks for a release only when all of these hold, and otherwise repeats
the bump the caller asked for, so it never lowers a bump the release tool
would infer by itself:

- the caller asked for ``auto``;
- the manifest still holds the latest tagged version (nothing is pending);
- no commit since that tag is a feature, a fix or a breaking change;
- a requirement that a published package ships differs from the tagged one.

The release is a patch, unless an open release pull request already holds a
higher version that someone chose. A forced ``patch`` would replace that
version, so the gate asks for the level that keeps it, and leaves the proposal
alone when no level does.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import re

# B404: git runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import tomllib
from pathlib import Path, PurePosixPath

RELEASING_SUBJECT = re.compile(r"(?:feat|fix)(?:\([^)]+\))?:")
BREAKING_SUBJECT = re.compile(r"[A-Za-z][A-Za-z0-9-]*(?:\([^)]+\))?!:")
BREAKING_FOOTER = re.compile(r"^BREAKING[- ]CHANGE\b", re.MULTILINE)
SHIPPED_TABLES = ("dependencies", "build-dependencies")
VERSION = re.compile(r"(\d+)\.(\d+)\.(\d+)")


class GateError(RuntimeError):
    """The history or a manifest cannot support a decision."""


def git(root: Path, *arguments: str) -> str:
    """Return the output of one read-only git command."""
    result = subprocess.run(  # nosec B603 B607: fixed executable, no shell
        ["git", "-C", str(root), *arguments], capture_output=True, text=True, check=False
    )
    if result.returncode != 0:
        raise GateError(f"git {arguments[0]} failed: {result.stderr.strip()}")
    return result.stdout


def latest_tag(root: Path, prefix: str) -> tuple[str, str] | None:
    """Return the highest stable release tag merged into HEAD, and its version."""
    found = []
    for tag in git(root, "tag", "--merged", "HEAD", "--list", f"{prefix}*").split():
        match = VERSION.fullmatch(tag.removeprefix(prefix))
        if match:
            found.append((tuple(int(part) for part in match.groups()), tag))
    if not found:
        return None
    version, tag = max(found)
    return tag, ".".join(str(part) for part in version)


def manifests(root: Path, revision: str) -> dict[str, dict]:
    """Return the root manifest and every workspace member manifest at a commit."""
    paths = [path for path in git(root, "ls-tree", "-r", "--name-only", revision).splitlines()
             if PurePosixPath(path).name == "Cargo.toml"]
    if "Cargo.toml" not in paths:
        raise GateError(f"{revision} has no root Cargo.toml")
    top = tomllib.loads(git(root, "show", f"{revision}:Cargo.toml"))
    members = [str(member).strip("/") for member in top.get("workspace", {}).get("members", [])]
    selected = {"Cargo.toml": top}
    for path in paths:
        folder = str(PurePosixPath(path).parent)
        if folder != "." and any(fnmatch.fnmatchcase(folder, member) for member in members):
            selected[path] = tomllib.loads(git(root, "show", f"{revision}:{path}"))
    return selected


def package_version(top: dict) -> str:
    """Return the version the release tool would read from the root manifest."""
    version = top.get("package", {}).get("version")
    if not isinstance(version, str):
        version = top.get("workspace", {}).get("package", {}).get("version")
    if not isinstance(version, str):
        raise GateError("the root manifest has no version")
    return version


def as_table(spec: str | dict) -> dict:
    """Return a requirement in its table form."""
    return {"version": spec} if isinstance(spec, str) else dict(spec)


def resolved(name: str, spec: str | dict, shared: dict) -> dict:
    """Return a requirement with its workspace inheritance applied."""
    local = as_table(spec)
    if not local.pop("workspace", False):
        return local
    base = as_table(shared.get(name, {}))
    features = sorted({*base.get("features", []), *local.get("features", [])})
    return base | local | ({"features": features} if features else {})


def shipped_requirements(found: dict[str, dict]) -> dict[tuple[str, str, str], object]:
    """Return every normal and build requirement of the publishable packages."""
    shared = found["Cargo.toml"].get("workspace", {}).get("dependencies", {})
    own = {data["package"]["name"] for data in found.values() if "package" in data}
    shipped: dict[tuple[str, str, str], object] = {}
    for data in found.values():
        package = data.get("package")
        if package is None or package.get("publish") is False or package.get("publish") == []:
            continue
        scopes = {"": data} | {f"{name}:": table for name, table in data.get("target", {}).items()}
        for scope, tables in scopes.items():
            for table in SHIPPED_TABLES:
                for name, spec in tables.get(table, {}).items():
                    local = resolved(name, spec, shared)
                    # A sibling's version moves with every release of the workspace.
                    if local.get("package", name) not in own:
                        shipped[(package["name"], scope + table, name)] = local
    return shipped


def asks_for_release(root: Path, span: str) -> bool:
    """Say whether the release tool would infer a bump from these commits.

    Only a commit's own subject counts, because an update's body can quote the
    subjects of an upstream changelog. A merge commit counts only when it marks
    a breaking change, and GitHub puts the pull request title in its body.
    """
    for kind in ("--no-merges", "--merges"):
        for message in git(root, "log", kind, "--format=%B%x00", span).split("\0"):
            lines = [line.strip() for line in message.splitlines() if line.strip()]
            subjects = lines[:1] if kind == "--no-merges" else lines[:2]
            if BREAKING_FOOTER.search(message) or any(map(BREAKING_SUBJECT.match, subjects)):
                return True
            if kind == "--no-merges" and any(map(RELEASING_SUBJECT.match, subjects)):
                return True
    return False


def level_of(released: str, proposed: str) -> str | None:
    """Return the bump that leads from the released to the proposed version."""
    old, new = VERSION.fullmatch(released), VERSION.fullmatch(proposed)
    if old is None or new is None:
        return None
    before, after = ([int(part) for part in match.groups()] for match in (old, new))
    if after <= before:
        return "patch"
    major, minor, patch = before
    levels = {"patch": [major, minor, patch + 1], "minor": [major, minor + 1, 0], "major": [major + 1, 0, 0]}
    return next((level for level, version in levels.items() if version == after), None)


def decide(root: Path, requested: str, prefix: str, proposal: str = "") -> tuple[str, str]:
    """Return the bump to request and the reason, in words for the run log."""
    if requested != "auto":
        return requested, f"the caller asked for a {requested} release"
    tagged = latest_tag(root, prefix)
    if tagged is None:
        return requested, "nothing has been released yet"
    tag, released = tagged
    current = manifests(root, "HEAD")
    if package_version(current["Cargo.toml"]) != released:
        return requested, f"the manifest already moved past {tag}"
    if asks_for_release(root, f"{tag}..HEAD"):
        return requested, f"a commit since {tag} already asks for a release"
    before, after = shipped_requirements(manifests(root, tag)), shipped_requirements(current)
    changed = sorted({key[2] for key in before.keys() | after.keys() if before.get(key) != after.get(key)})
    if not changed:
        return requested, f"no published requirement changed since {tag}"
    level = level_of(released, package_version(tomllib.loads(proposal))) if proposal else "patch"
    if level is None:
        return requested, "the open release pull request holds a version no bump reproduces; leaving it alone"
    return level, f"published requirements changed since {tag}: {', '.join(changed)}"


def main() -> int:
    """Print the decision and hand it to the next job."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--bump", choices=("auto", "patch", "minor", "major"), default="auto")
    parser.add_argument("--tag-prefix", default="v")
    parser.add_argument("--proposal", type=Path, help="root Cargo.toml of the open release pull request, if any")
    arguments = parser.parse_args()
    proposal = arguments.proposal.read_text(encoding="utf-8") if arguments.proposal else ""
    bump, reason = decide(arguments.repo, arguments.bump, arguments.tag_prefix, proposal)
    print(f"bump={bump}: {reason}")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a", encoding="utf-8") as handle:
            handle.write(f"bump={bump}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

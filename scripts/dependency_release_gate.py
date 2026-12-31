#!/usr/bin/env python3
"""Decide whether a dependency update in a library crate needs its own release.

Dependabot commits are ``chore(deps)`` or ``deps(deps)``, which never cut a
release. That is right for a lockfile-only update: a published library ships
its requirements, and every consumer resolves its own lockfile. It is wrong
when the update changed a requirement in ``Cargo.toml``, because the crates
that depend on this one cannot see the change until it is published.

The gate asks for at least a patch release when both of these hold:

- the manifest still holds the latest tagged version (nothing is pending);
- a requirement that a published package ships differs from the tagged one.

It only sets a minimum. The release tool still infers the bump from the
commits, and still keeps a higher version chosen in an open release pull
request, because it reads both when it publishes.
"""

from __future__ import annotations

import argparse
import fnmatch
import os
import posixpath
import re

# B404: git runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import sys
import tomllib
from collections.abc import Iterator
from pathlib import Path, PurePosixPath

# The workflow runs this isolated (-I), which leaves the script's own folder out.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from pending_release import precedence  # noqa: E402

SHIPPED_TABLES = ("dependencies", "build-dependencies")
# No pre-release and no build metadata.
STABLE = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")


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
    """Return the highest stable release tag merged into HEAD, and its version.

    Whether a tag names a version is decided as the release tool does.
    """
    found = []
    # Git allows other Unicode white space in a tag name, so split only on newlines.
    for tag in git(root, "tag", "--merged", "HEAD", "--list", "--", f"{prefix}*").split("\n"):
        version = tag.removeprefix(prefix)
        if STABLE.fullmatch(version) and (key := precedence(version)):
            found.append((key, tag, version))
    if not found:
        return None
    _, tag, version = max(found)
    return tag, version


def matches(folder: tuple[str, ...], pattern: tuple[str, ...]) -> bool:
    """Match a folder as the release tool does: ``*`` stays in one segment, ``**`` spans any number."""
    if not pattern:
        return not folder
    if pattern[0] == "**":
        return any(matches(folder[skipped:], pattern[1:]) for skipped in range(len(folder) + 1))
    return bool(folder) and fnmatch.fnmatchcase(folder[0], pattern[0]) and matches(folder[1:], pattern[1:])


def member_lists(top: dict) -> tuple[list[tuple[str, ...]], list[tuple[str, ...]]]:
    """Return the workspace's ``members`` and ``exclude`` patterns."""
    workspace = top.get("workspace", {})
    members, excluded = ([PurePosixPath(entry).parts for entry in workspace.get(key, [])] for key in ("members", "exclude"))
    return members, excluded


def is_excluded(folder: tuple[str, ...], top: dict) -> bool:
    """Apply ``exclude`` to a folder and all below it, unless ``members`` spells the folder out."""
    members, excluded = member_lists(top)
    parents = [folder[:length] for length in range(1, len(folder) + 1)]
    return not any(parent in members for parent in parents) and any(
        matches(parent, pattern) for parent in parents for pattern in excluded)


def is_listed(path: str, top: dict) -> bool:
    """Say whether ``members`` makes this manifest part of the workspace, as Cargo reads it."""
    folder = PurePosixPath(path).parent.parts
    return any(matches(folder, member) for member in member_lists(top)[0]) and not is_excluded(folder, top)


def is_released(path: str, top: dict) -> bool:
    """Say whether the release tool moves this manifest. It lets ``exclude`` win, but only for the folder itself."""
    folder, (members, excluded) = PurePosixPath(path).parent.parts, member_lists(top)
    return not folder or (any(matches(folder, member) for member in members)
                          and not any(matches(folder, pattern) for pattern in excluded))


def path_dependencies(path: str, data: dict, top: dict) -> list[str]:
    """Return the manifest path of every path dependency of one manifest."""
    folder, shared = posixpath.dirname(path), top.get("workspace", {}).get("dependencies", {})
    found = []
    for _, name, spec in requirements(data, (*SHIPPED_TABLES, "dev-dependencies")):
        # A path inherited from the workspace starts at the root.
        inherited = isinstance(spec, dict) and spec.get("workspace")
        if target := resolved(name, spec, shared).get("path"):
            found.append(posixpath.normpath(posixpath.join("" if inherited else folder, target, "Cargo.toml")))
    return found


def manifests(root: Path, revision: str) -> dict[str, dict]:
    """Return the root manifest and every workspace member manifest at a commit.

    As in Cargo, a path dependency inside a workspace is a member too, even
    when ``members`` does not name it.
    """
    # Without -z, Git quotes a path that is not plain ASCII.
    paths = {path for path in git(root, "ls-tree", "-r", "-z", "--name-only", revision).split("\0")
             if PurePosixPath(path).name == "Cargo.toml"}
    if "Cargo.toml" not in paths:
        raise GateError(f"{revision} has no root Cargo.toml")
    top = tomllib.loads(git(root, "show", f"{revision}:Cargo.toml"))
    selected, waiting = {}, ["Cargo.toml", *sorted(path for path in paths if is_listed(path, top))]
    while waiting:
        path = waiting.pop()
        if path in selected:
            continue
        selected[path] = tomllib.loads(git(root, "show", f"{revision}:{path}"))
        if "workspace" in top:
            waiting += [target for target in path_dependencies(path, selected[path], top)
                        if target in paths and not is_excluded(PurePosixPath(target).parent.parts, top)]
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


def requirements(data: dict, kinds: tuple[str, ...]) -> Iterator[tuple[str, str, str | dict]]:
    """Yield the table, name and specification of each requirement, target-specific ones included."""
    scopes = {"": data} | {f"{name}:": table for name, table in data.get("target", {}).items()}
    for scope, tables in scopes.items():
        for kind in kinds:
            for name, spec in tables.get(kind, {}).items():
                yield scope + kind, name, spec


def published(package: dict, top: dict) -> bool:
    """Say whether a package may be published, with workspace inheritance applied."""
    publish = package.get("publish", True)
    if isinstance(publish, dict):
        publish = top.get("workspace", {}).get("package", {}).get("publish", True)
    return publish not in (False, [])


def shipped_requirements(found: dict[str, dict]) -> dict[tuple[str, str, str], object]:
    """Return every normal and build requirement of the publishable packages."""
    top = found["Cargo.toml"]
    shared = top.get("workspace", {}).get("dependencies", {})
    # The release tool moves a requirement with every release when its key, not
    # a renamed ``package``, is one of these names and it stands in a manifest the
    # tool visits. A new version is no change then.
    moved = {data["package"]["name"] for path, data in found.items() if "package" in data and is_released(path, top)}
    shipped: dict[tuple[str, str, str], object] = {}
    for path, data in found.items():
        package = data.get("package")
        if package is None or not published(package, top):
            continue
        for table, name, spec in requirements(data, SHIPPED_TABLES):
            local = resolved(name, spec, shared)
            # An inherited version stands in the root manifest, which the tool always visits.
            visited = is_released(path, top) or (isinstance(spec, dict) and spec.get("workspace"))
            # Cargo publishes no path.
            unshipped = {"path", "version"} if name in moved and visited else {"path"}
            shipped[(package["name"], table, name)] = {key: value for key, value in local.items() if key not in unshipped}
    return shipped


def decide(root: Path, prefix: str) -> tuple[str, str]:
    """Return the minimum bump, or nothing, and the reason in words for the run log."""
    tagged = latest_tag(root, prefix)
    if tagged is None:
        return "", "nothing has been released yet"
    tag, released = tagged
    current = manifests(root, "HEAD")
    if package_version(current["Cargo.toml"]) != released:
        return "", f"the manifest already moved past {tag}"
    # The full name, so that Git never reads a tag that starts with "-" as an option.
    before, after = shipped_requirements(manifests(root, f"refs/tags/{tag}")), shipped_requirements(current)
    changed = sorted({key[2] for key in before.keys() | after.keys() if before.get(key) != after.get(key)})
    if not changed:
        return "", f"no published requirement changed since {tag}"
    return "patch", f"published requirements changed since {tag}: {', '.join(changed)}"


def main() -> int:
    """Print the decision and hand it to the next job."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", type=Path, default=Path("."))
    parser.add_argument("--tag-prefix", default="v")
    arguments = parser.parse_args()
    # The release tool takes a blank input as not given and uses its default.
    prefix = arguments.tag_prefix if arguments.tag_prefix.strip() else parser.get_default("tag_prefix")
    minimum, reason = decide(arguments.repo, prefix)
    print(f"minimum bump: {minimum or 'none'} ({reason})")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a", encoding="utf-8") as handle:
            handle.write(f"minimum-bump={minimum}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env python3
"""Say when a vendored crate can go back to its upstream release.

A repository records each vendored crate in ``.github/vendored-crates.toml``:
where the copy is, why it exists, and what an upstream release must have before
the copy can go. ``check`` compares each record with the newest stable release
on crates.io. A release that is merely newer never counts as ready: every
condition of the record has to hold for it.

``check`` reads public data only and writes its result to a file. ``notify``
turns that file into at most one issue per crate. It edits the issue in place,
closes it when the record is gone or the release no longer qualifies, and leaves
an issue that a person closed alone until a newer release qualifies.

A lookup that fails is an error, never "not ready yet".
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import sys
import tarfile
import tomllib
from collections.abc import Iterator
from dataclasses import asdict, dataclass
from pathlib import Path, PurePosixPath

# `python3 -I` leaves the script's own folder off the module path.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from dependent_update import (  # noqa: E402
    NAME, PAGE_SIZE, REPOSITORY, ChainError, Client, Fetch, Version, index_path, stable,
)

RECORD = ".github/vendored-crates.toml"
BOT = "github-actions[bot]"
MARKER = re.compile(r"<!-- vendored-crate: ([^@\s]+)@(\S+) -->")
WITHDRAWN = "<!-- vendored-crate-withdrawn -->"
NUMBER = "0|[1-9][0-9]*"
# A number in a prerelease has no leading zero either, and no identifier is empty.
WORD = f"(?:{NUMBER}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)"
BUILD = r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
STABLE = re.compile(rf"(?:{NUMBER})(?:\.(?:{NUMBER})){{2}}{BUILD}")
# Only wildcards can follow a wildcard, and only three numbers can have a suffix.
COMPARATOR = re.compile(
    rf"(\^|~|=|>=|<=|>|<)?\s*({NUMBER})(?:\.({NUMBER})(?:\.({NUMBER})(-{WORD}(?:\.{WORD})*)?{BUILD}|\.([*xX]))?|(?:\.([*xX])){{1,2}})?")
# What a condition can ask of the release, by the keys it uses.
CONDITIONS = {
    frozenset({"release"}),
    frozenset({"dependency", "absent"}),
    frozenset({"dependency", "allows"}),
    frozenset({"file", "contains"}),
    frozenset({"file", "lacks"}),
}
SKIPPED = {".git", "target", "node_modules"}
# Each dependency table, with the older name that Cargo still reads when the first is absent.
DEPENDENCY_TABLES = (
    ("dependencies", "dependencies"), ("dev-dependencies", "dev_dependencies"), ("build-dependencies", "build_dependencies"))

# Where a patch can take a crate from in place of crates.io.
SOURCES = {"path", "git", "registry", "registry-index"}


@dataclass(frozen=True)
class Finding:
    """One condition, and whether the release meets it."""

    met: bool
    text: str


@dataclass(frozen=True)
class Result:
    """One vendored crate compared with its newest stable release."""

    crate: str
    version: str
    path: str
    reason: str
    release: str
    findings: tuple[Finding, ...]

    @property
    def ready(self) -> bool:
        """Every condition holds."""
        return all(finding.met for finding in self.findings)


def fixed_parts(operator: str, given: list[int]) -> int:
    """Count the leading version parts that have to stay the same."""
    if operator == "^":
        return next((place for place, part in enumerate(given) if part), len(given) - 1) + 1
    return min(len(given), 2) if operator == "~" else len(given)


def admits(comparator: str, version: Version) -> bool:
    """Apply one comparator of a Cargo version requirement to a stable version."""
    match = COMPARATOR.fullmatch(comparator.strip())
    if match is None:
        raise ChainError(f"cannot read version requirement {comparator.strip()!r}")
    given = [int(part) for part in match.group(2, 3, 4) if part]
    prerelease, wildcard = match[5], match[6] or match[7]
    floor = tuple(given + [0] * (3 - len(given)))
    operator = match[1] or ("=" if wildcard else "^")
    fixed = fixed_parts(operator, given)
    same = version[:fixed] == floor[:fixed]
    # 1.2.3-rc.1 comes before 1.2.3, so a stable version never equals a prerelease.
    equal = same and not prerelease
    return {
        "^": same and version >= floor,
        "~": same and version >= floor,
        "=": equal,
        ">=": version >= floor,
        # `>1.2` leaves out every 1.2.x, and `<=1.2` lets each of them in.
        ">": version >= floor and not equal,
        "<": version < floor,
        "<=": version < floor or equal,
    }[operator]


def satisfies(requirement: str, version: Version) -> bool:
    """Apply a Cargo version requirement, with its comma-separated comparators."""
    return requirement.strip() in {"*", "x", "X"} or all([admits(comparator, version) for comparator in requirement.split(",")])


def checked_condition(crate: str, condition: object) -> dict:
    """Return one condition if its keys and values make sense."""
    if not isinstance(condition, dict) or frozenset(condition) - {"crate"} not in CONDITIONS:
        raise ChainError(f"{crate}: cannot read the condition {condition!r}")
    for key, value in condition.items():
        good = {"absent": value is True,
                "allows": isinstance(value, list) and value != [] and all(isinstance(item, str) for item in value)}
        if not good.get(key, isinstance(value, str) and value != ""):
            raise ChainError(f"{crate}: {key} = {value!r} is not usable in a condition")
    for requirement in (*condition.get("allows", ()), condition.get("release", "*")):
        satisfies(requirement, (0, 0, 0))
    for key in ("contains", "lacks"):
        try:
            re.compile(condition.get(key, ""))
        except re.error as error:
            raise ChainError(f"{crate}: {key} is not a regular expression: {error}") from None
    for name in (condition.get("crate", "x"), condition.get("dependency", "x")):
        if not NAME.fullmatch(name):
            raise ChainError(f"{crate}: {name!r} is not a crate name")
    return condition


def checked_entry(root: Path, entry: dict) -> None:
    """Refuse an entry that is unclear or names a copy that is gone."""
    name = entry.get("name")
    if set(entry) != {"name", "version", "path", "reason", "drop-when"}:
        raise ChainError(f"{name}: needs exactly name, version, path, reason and drop-when")
    if not all(isinstance(entry[key], str) and entry[key].strip() for key in ("name", "version", "path", "reason")):
        raise ChainError(f"{name}: name, version, path and reason must be text")
    if not NAME.fullmatch(name) or not STABLE.fullmatch(entry["version"]):
        raise ChainError(f"{name} {entry['version']} is not a crate name and a stable version")
    if not isinstance(entry["drop-when"], list) or not entry["drop-when"]:
        raise ChainError(f"{name}: say in drop-when what an upstream release must have")
    for condition in entry["drop-when"]:
        checked_condition(name, condition)
    path = PurePosixPath(entry["path"])
    if path.is_absolute() or ".." in path.parts or not (root / path).exists():
        raise ChainError(f"{name}: {path} is not in the repository; remove the entry if the copy is gone")


def load_record(root: Path) -> list[dict]:
    """Read and validate the record of vendored crates."""
    data = read_toml(root / RECORD)
    # True and 1.0 equal 1 in Python, so the text is compared.
    if repr(data.get("schema")) != "1" or set(data) - {"schema", "crate"}:
        raise ChainError(f"{RECORD} needs schema = 1 and [[crate]] entries only")
    entries = data.get("crate", [])
    # An empty record closes every issue, so a slip must not read as one.
    if not isinstance(entries, list) or not all(isinstance(entry, dict) for entry in entries):
        raise ChainError(f"{RECORD} needs each crate as its own [[crate]] table")
    for entry in entries:
        checked_entry(root, entry)
    if len({entry["name"] for entry in entries}) != len(entries):
        raise ChainError(f"{RECORD} records a crate twice")
    return entries


def read_toml(path: Path) -> dict:
    """Read one of Cargo's files."""
    try:
        # Cargo skips a byte order mark.
        return tomllib.loads(path.read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as error:
        older = " (Cargo reads TOML 1.1, which needs Python 3.15 here)" if sys.version_info < (3, 15) else ""
        raise ChainError(f"cannot read {path}: {error}{older}") from None


def merged(base: dict, over: dict) -> dict:
    """Merge two configurations as Cargo does, where the second wins."""
    return {**base, **{key: merged(base[key], value) if isinstance(value, dict) and isinstance(base.get(key), dict) else value
                       for key, value in over.items()}}


def configuration(path: Path, root: Path, parents: tuple[Path, ...] = ()) -> dict:
    """Read one of Cargo's configuration files on top of the files that it includes."""
    if path in parents or not path.is_relative_to(root):
        raise ChainError(f"{parents[-1]} includes {path}, which is outside the repository or includes itself")
    data, base = read_toml(path), {}
    if "paths" in data:
        raise ChainError(f"{path} replaces crates through paths, which this check cannot name; use [patch] instead")
    included = data.get("include", [])
    for item in included if isinstance(included, list) else [included]:
        item = item if isinstance(item, dict) else {"path": item}
        target = Path(os.path.normpath(path.parent / item["path"]))
        if target.is_file() or not item.get("optional"):
            base = merged(base, configuration(target, root, (*parents, path)))
    return merged(base, data)


def cargo_files(root: Path, copies: list[Path]) -> Iterator[tuple[Path, dict]]:
    """Yield what can replace a crate: each manifest, and the configuration that Cargo uses."""
    def ours(pattern: str) -> Iterator[Path]:
        for path in root.rglob(pattern):
            # The files inside a vendored copy are upstream's own.
            inside = any(path.is_relative_to(copy) for copy in copies)
            if path.is_file() and not inside and not SKIPPED & set(path.relative_to(root).parts):
                yield path

    for manifest in ours("Cargo.toml"):
        yield manifest, read_toml(manifest)
    # Of the two names, Cargo reads only the one without an extension when a directory has both.
    used = {path.parent.parent: path for name in ("config.toml", "config") for path in ours(f".cargo/{name}")}
    effective: dict[Path, dict] = {}
    # A folder takes the configuration of the folders above it, and its own wins. Parents sort first.
    for folder, path in sorted(used.items()):
        above = next((effective[parent] for parent in folder.parents if parent in effective), {})
        effective[folder] = merged(above, configuration(path, root))
        yield path, effective[folder]


def replaced_name(package: str) -> str:
    """Return the crate name in a package ID, which can be a name, a URL or a URL with a name, and has a version."""
    url, _, fragment = package.partition("#") if "://" in package else ("", "", package)
    name = re.split("[:@]", fragment)[0]
    # A URL with only a version after it ends in the name.
    return name if re.match("[A-Za-z_]", name) else url.partition("?")[0].rstrip("/").rsplit("/", 1)[-1]


def replaced_crates(data: dict) -> Iterator[str]:
    """Yield each crate that a file replaces, or takes from Git."""
    for package, spec in data.get("replace", {}).items():
        if SOURCES & set(spec):
            yield replaced_name(package)
    scopes = [data, data.get("workspace", {}), *data.get("target", {}).values()]
    tables = [(table, SOURCES) for table in data.get("patch", {}).values()] + [
        (scope.get(name, scope.get(older, {})), {"git"}) for scope in scopes for name, older in DEPENDENCY_TABLES]
    for table, sources in tables:
        for key, spec in table.items():
            if isinstance(spec, dict) and sources & set(spec):
                yield spec.get("package", key)


def unrecorded(root: Path, entries: list[dict]) -> list[str]:
    """Say which replaced crates have no entry in the record."""
    root = root.resolve()
    known = {entry["name"] for entry in entries}
    found: dict[str, Path] = {}
    for path, data in cargo_files(root, [root / entry["path"] for entry in entries]):
        for crate in replaced_crates(data):
            # One entry covers the crate everywhere, so the first place is enough.
            found.setdefault(crate, path)
    return [f"{crate} is replaced in {path.relative_to(root)} but not recorded in {RECORD}"
            for crate, path in sorted(found.items()) if crate not in known]


class Registry:
    """Read crates.io once per crate and release."""

    def __init__(self, index: Fetch, archive: Fetch) -> None:
        self.index, self.archive = index, archive
        self.releases: dict[str, dict[Version, dict]] = {}
        self.archives: dict[str, bytes] = {}

    def stable_releases(self, crate: str, *, required: bool = True) -> dict[Version, dict]:
        """Return the index entry of every stable version that is not yanked."""
        if crate not in self.releases:
            listed = self.index(index_path(crate))
            # The index finds a name in any case, but dependencies are compared by their exact name.
            if other := next((entry["name"] for entry in listed if entry["name"] != crate), None):
                raise ChainError(f"crates.io spells {crate} as {other}")
            self.releases[crate] = {version: entry for entry in listed
                                    if not entry.get("yanked") and (version := stable(entry["vers"]))}
        if required and not self.releases[crate]:
            raise ChainError(f"crates.io lists no usable stable version of {crate}")
        return self.releases[crate]

    def newest(self, crate: str) -> dict:
        """Return the index entry of the newest stable release."""
        releases = self.stable_releases(crate)
        return releases[max(releases)]

    def text(self, entry: dict, path: str) -> str | None:
        """Return one file of a release, after checking the archive against the index."""
        name = f"{entry['name']}-{entry['vers']}"
        if name not in self.archives:
            self.archives[name] = self.archive(f"/crates/{entry['name']}/{name}.crate")
        if hashlib.sha256(self.archives[name]).hexdigest() != entry["cksum"]:
            raise ChainError(f"the archive of {name} does not match the crates.io index")
        # Read in memory, never extracted to disk.
        with tarfile.open(fileobj=io.BytesIO(self.archives[name]), mode="r:gz") as archive:
            try:
                member = archive.extractfile(f"{name}/{path}")
            except KeyError:
                return None
            return member.read().decode("utf-8", "replace") if member else None


def source_finding(condition: dict, entry: dict, label: str, registry: Registry) -> Finding:
    """Look for a pattern in one source file of the release."""
    text = registry.text(entry, condition["file"])
    if text is None:
        # A moved file says nothing about the fix, so a person has to look.
        return Finding(False, f"{label} has no {condition['file']}; update the record")
    wanted = "contains" in condition
    pattern = condition["contains" if wanted else "lacks"]
    found = re.search(pattern, text, re.MULTILINE) is not None
    return Finding(found is wanted, f"{condition['file']} in {label} {'has' if found else 'does not have'} `{pattern}`")


def allowed_finding(condition: dict, needed: list[dict], label: str, registry: Registry) -> Finding:
    """Ask which version of a dependency Cargo would pick."""
    available = registry.stable_releases(condition["dependency"], required=bool(needed))
    text = f"{label} does not use {condition['dependency']}"
    for item in needed:
        # Cargo picks the newest version that the requirement admits, so a patch
        # release of the dependency can be enough without a new upstream release.
        newest = max((version for version in available if satisfies(item["req"], version)), default=None)
        chosen = available[newest]["vers"] if newest else "no stable version"
        text = f"{label} needs {condition['dependency']} {item['req']}, which allows {chosen}"
        if newest is None or not any(satisfies(wanted, newest) for wanted in condition["allows"]):
            return Finding(False, f"{text}, not {' or '.join(condition['allows'])}")
    return Finding(True, text)


def evaluate(condition: dict, crate: str, registry: Registry) -> Finding:
    """Compare one condition with the newest stable release of its crate."""
    entry = registry.newest(condition.get("crate", crate))
    label = f"{entry['name']} {entry['vers']}"
    if "release" in condition:
        met = satisfies(condition["release"], stable(entry["vers"]))
        return Finding(met, f"{label} {'is' if met else 'is not'} {condition['release']}")
    if "file" in condition:
        return source_finding(condition, entry, label, registry)
    # Looked up even when it is not needed, so that a mistyped name fails the run.
    registry.stable_releases(condition["dependency"], required=False)
    # A build can leave an optional dependency out, and never has a development one.
    needed = [item for item in entry["deps"]
              if (item.get("package") or item["name"]) == condition["dependency"] and item.get("kind") != "dev"]
    if "allows" in condition:
        return allowed_finding(condition, needed, label, registry)
    present = any(not item["optional"] for item in needed)
    return Finding(not present, f"{label} {'still needs' if present else 'does not need'} {condition['dependency']}")


def compare(entry: dict, registry: Registry) -> Result:
    """Compare one vendored crate with its newest stable release."""
    newest = registry.newest(entry["name"])
    findings = [evaluate(condition, entry["name"], registry) for condition in entry["drop-when"]]
    if stable(newest["vers"]) < stable(entry["version"]):
        findings.append(Finding(False, f"{newest['vers']} is older than the vendored {entry['version']}"))
    return Result(entry["name"], entry["version"], entry["path"], entry["reason"], newest["vers"], tuple(findings))


def checklist(result: Result) -> str:
    """List the conditions with a mark each."""
    return "\n".join(f"- {'✅' if finding.met else '❌'} {finding.text}" for finding in result.findings)


def report(results: list[Result]) -> str:
    """Describe every vendored crate for the job summary."""
    if not results:
        return "No vendored crates are recorded.\n"
    return "\n".join(
        f"### {result.crate} {result.version}: {'can go' if result.ready else 'still needed'}\n\n"
        f"{result.reason}\n\nNewest stable release: {result.release}\n\n{checklist(result)}\n" for result in results)


def title_for(result: Result) -> str:
    """Name the crate and the release that is ready."""
    return f"Vendored {result.crate} can go: {result.release} has what we need"


def body_for(result: Result) -> str:
    """Describe what qualifies and what to do. It holds no date, so an unchanged state changes nothing."""
    return (
        f"`{result.path}` is a vendored copy of `{result.crate}` {result.version}. It exists because: {result.reason}\n\n"
        f"[{result.crate} {result.release}](https://crates.io/crates/{result.crate}/{result.release}) "
        f"meets every condition in `{RECORD}`:\n\n{checklist(result)}\n\n"
        "To switch, depend on the published crate, run the full tests, and remove the copy, its patch files and its entry in "
        f"`{RECORD}`. If something is still missing upstream, add it to `drop-when` instead.\n\n"
        "This issue is kept up to date by the vendored crate check. Close it to hear about the next release instead.\n\n"
        f"<!-- vendored-crate: {result.crate}@{result.release} -->\n")


def own_issues(repository: str, api: Client) -> dict[str, list[dict]]:
    """Return the issues of this check for each crate, newest first."""
    found: dict[str, list[dict]] = {}
    number = 1
    while True:
        page = api.json(f"/repos/{repository}/issues?creator={BOT.replace('[', '%5B').replace(']', '%5D')}&state=all"
                        f"&sort=created&direction=desc&per_page={PAGE_SIZE}&page={number}")
        for issue in page:
            match = MARKER.search(issue.get("body") or "")
            # Anyone can copy the marker, so the author has to be the workflow.
            if match and "pull_request" not in issue and issue["user"]["login"] == BOT:
                found.setdefault(match[1], []).append(issue)
        if len(page) < PAGE_SIZE:
            return found
        number += 1


def withdrawn(issue: dict, where: str, api: Client) -> bool:
    """Say whether this check closed the issue, and nobody has closed it by hand since."""
    if WITHDRAWN not in issue["body"]:
        return False
    # The list of issues does not say who closed them.
    closer = api.json(f"{where}/{issue['number']}").get("closed_by")
    return closer is not None and closer["login"] == BOT


def announce(result: Result, issue: dict | None, where: str, api: Client) -> str:
    """Open, edit or reopen the issue of a crate that can go, unless a person closed it for this release."""
    about = f"for {result.crate} {result.release}"
    wanted = {"title": title_for(result), "body": body_for(result)}
    if issue is None:
        number = json.loads(api.send("POST", where, wanted)[1])["number"]
        return f"opened #{number} {about}"
    number, is_open = issue["number"], issue["state"] == "open"
    told = stable(MARKER.search(issue["body"])[2])
    if not is_open and told and stable(result.release) <= told and not withdrawn(issue, where, api):
        return f"#{number} {about} was closed; leaving it"
    if is_open and all(issue[key].strip() == value.strip() for key, value in wanted.items()):
        return f"#{number} already says so {about}"
    api.send("PATCH", f"{where}/{number}", wanted if is_open else {**wanted, "state": "open"})
    return f"{'updated' if is_open else 'reopened'} #{number} {about}"


def close(issue: dict, where: str, api: Client, **changes: str) -> None:
    """Close one issue of this check."""
    api.send("PATCH", f"{where}/{issue['number']}", {"state": "closed", **changes})


def withdraw(issue: dict, where: str, api: Client, state_reason: str, why: str) -> None:
    """Close an issue that no longer holds, and mark it so that it can be reopened for the same release."""
    close(issue, where, api, state_reason=state_reason, body=f"{issue['body'].rstrip()}\n\nClosed: {why}.\n\n{WITHDRAWN}\n")


def notify(repository: str, results: list[Result], api: Client) -> list[str]:
    """Keep one issue for each crate that can go, and say what was done."""
    where, done = f"/repos/{repository}/issues", []
    existing = {}
    for crate, (newest, *older) in own_issues(repository, api).items():
        existing[crate] = newest
        # GitHub lists a new issue with a delay, so a run right after another one can open a second.
        for issue in (issue for issue in older if issue["state"] == "open"):
            close(issue, where, api, state_reason="not_planned")
            done.append(f"closed #{issue['number']}: #{newest['number']} is newer")
    for result in results:
        issue = existing.pop(result.crate, None)
        if result.ready:
            done.append(announce(result, issue, where, api))
        elif issue and issue["state"] == "open":
            withdraw(issue, where, api, "not_planned", f"{result.release} does not meet every condition")
            done.append(f"closed #{issue['number']}: {result.crate} {result.release} does not qualify")
    for crate, issue in existing.items():
        if issue["state"] == "open":
            withdraw(issue, where, api, "completed", f"{RECORD} no longer lists the crate")
            done.append(f"closed #{issue['number']}: {crate} is no longer vendored")
    return done


def load_results(path: Path) -> list[Result]:
    """Read the results an earlier step wrote."""
    return [Result(**{**data, "findings": tuple(Finding(**finding) for finding in data["findings"])})
            for data in json.loads(path.read_text(encoding="utf-8"))]


def main() -> int:
    """Run one phase. Only ``notify`` needs a token."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("phase", choices=("check", "notify"))
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--repository", default="")
    parser.add_argument("--results", type=Path, required=True)
    arguments = parser.parse_args()
    if arguments.phase == "notify":
        if not REPOSITORY.fullmatch(arguments.repository):
            raise ChainError("expected an owner/repository name")
        api = Client("api.github.com", os.environ.get("GH_TOKEN", ""))
        print("\n".join(notify(arguments.repository, load_results(arguments.results), api)) or "No issue is needed.")
        return 0
    entries = load_record(arguments.root)
    static = Client("static.crates.io")
    registry = Registry(Client("index.crates.io").json_lines, lambda route: static.send("GET", route)[1])
    results = [compare(entry, registry) for entry in entries]
    arguments.results.write_text(json.dumps([asdict(result) for result in results]), encoding="utf-8")
    text = report(results)
    print(text)
    if summary := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary, "a", encoding="utf-8") as handle:
            handle.write(text)
    if output := os.environ.get("GITHUB_OUTPUT"):
        # The comparison is complete, so its issues can be written even if a crate is not recorded.
        with open(output, "a", encoding="utf-8") as handle:
            handle.write("compared=true\n")
    missing = unrecorded(arguments.root, entries)
    for problem in missing:
        print(f"::error title=Unrecorded crate::{problem}")
    return 1 if missing else 0


if __name__ == "__main__":
    try:
        raise SystemExit(main())
    except ChainError as problem:
        raise SystemExit(f"::error title=Vendored crates::{problem}") from None

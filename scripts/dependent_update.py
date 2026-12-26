#!/usr/bin/env python3
"""Move a repository to newly published ThreatFlux crates, after they settle.

This runs in the repository that *uses* the crates. It reads public data only
(the crates.io index and the upstream repositories' release pull requests), so
the upstream repositories need no access to this one.

``plan`` compares ``Cargo.lock`` with crates.io and decides:

- ``none``: every listed crate is current;
- ``retire``: the same, but an outdated chain pull request is still open;
- ``wait``: something is newer, but another listed upstream is part-way
  through a release, so updating now would mean a second pull request soon.
  The wait ends after ``--max-wait-hours``, counted from the publication that
  has waited longest, so one stuck release never blocks the others for good;
- ``propose``: update the manifest and lockfile and open one pull request.

``propose`` opens that pull request. Its branch name is derived from the target
versions, so a repeated run finds the open pull request and leaves it (and its
approvals) alone. When the targets change, or main has moved into a conflict,
it opens a new pull request on current main and closes the one it replaces.
When a person closes one, the versions it proposed are not proposed again; the
next version of each crate is. An update that would bring a closed version back
through its own dependencies is held as well. It writes nothing when main moved,
or a chain pull request was opened, closed or declined, after the plan was made:
the next run decides afresh.
"""

from __future__ import annotations

import argparse
import base64
import copy
import hashlib
import http.client
import itertools
import json
import os
import re
import ssl

# B404: cargo runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import tomllib
from collections.abc import Callable
from dataclasses import asdict, dataclass, replace
from datetime import UTC, datetime
from operator import itemgetter
from pathlib import Path

BRANCH_PREFIX = "automation/crate-chain/"
PAGE_SIZE = 100
# The two ways Cargo.lock can spell crates.io.
CRATES_IO = ("registry+https://github.com/rust-lang/crates.io-index", "sparse+https://index.crates.io/")
# Enough to try every combination of six updates.
MAX_TRIALS = 64
CLOSED = "which was proposed and closed"
REPLACED = "<!-- crate-chain-replaced -->"
TARGETS = re.compile(r"<!-- crate-chain: ([^>]*) -->")
FILES = ("Cargo.toml", "Cargo.lock")
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]*")
REPOSITORY = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
STABLE = re.compile(r"(\d+)\.(\d+)\.(\d+)(?:\+[0-9A-Za-z.-]+)?")
REQUIREMENT = re.compile(r"\^?(\d+)(?:\.(\d+))?(?:\.(\d+))?")
Version = tuple[int, int, int]
Fetch = Callable[[str], object]


class ChainError(RuntimeError):
    """The update cannot be planned or proposed safely."""


@dataclass(frozen=True)
class Published:
    """One version on crates.io, spelled as published, and when it was."""

    text: str
    moment: str


@dataclass(frozen=True)
class Update:
    """One crate this repository can move to."""

    crate: str
    current: str
    target: str
    published_at: str
    new_requirement: str = ""


@dataclass(frozen=True)
class Plan:
    """What to do now, and why."""

    action: str
    updates: tuple[Update, ...]
    reasons: tuple[str, ...]
    # The chain pull requests that were open when the plan was made.
    open_pulls: tuple[int, ...] = ()
    # Each ``crate@version`` a person closed. It must not come back through Cargo's resolution.
    refused: tuple[str, ...] = ()


def stable(text: str) -> Version | None:
    """Parse a stable version; pre-releases return None."""
    match = STABLE.fullmatch(text)
    return (int(match[1]), int(match[2]), int(match[3])) if match else None


def upstreams(text: str) -> dict[str, tuple[str, ...]]:
    """Parse ``repository: crate, crate`` lines."""
    found: dict[str, tuple[str, ...]] = {}
    for line in filter(None, (raw.strip() for raw in text.splitlines())):
        repository, separator, crates = line.partition(":")
        names = tuple(filter(None, re.split(r"[\s,]+", crates)))
        if (not separator or not REPOSITORY.fullmatch(f"o/{repository.strip()}") or repository.strip() in {".", ".."}
                or not names or not all(NAME.fullmatch(name) for name in names)):
            raise ChainError(f"expected 'repository: crate, crate', got {line!r}")
        found[repository.strip()] = names
    if not found:
        raise ChainError("no upstream repositories were listed")
    return found


def index_path(crate: str) -> str:
    """Return a crate's path in the crates.io sparse index."""
    name = crate.lower()
    if len(name) <= 2:
        return f"/{len(name)}/{name}"
    if len(name) == 3:
        return f"/3/{name[0]}/{name}"
    return f"/{name[:2]}/{name[2:4]}/{name}"


def usable_versions(entries: list[dict]) -> dict[Version, Published]:
    """Return every stable version that is not yanked."""
    usable = {version: Published(entry["vers"], entry.get("pubtime") or "") for entry in entries
              if not entry.get("yanked") and (version := stable(entry["vers"]))}
    if not usable:
        raise ChainError("crates.io lists no usable stable version")
    return usable


def accepts(requirement: str, version: Version) -> bool:
    """Apply Cargo's caret rule to a plain or ``^`` requirement."""
    match = REQUIREMENT.fullmatch(requirement.strip())
    if match is None:
        raise ChainError(f"requirement {requirement!r} is not a plain caret requirement; update it by hand")
    given = [int(part) for part in match.groups() if part is not None]
    floor = tuple(given + [0] * (3 - len(given)))
    fixed = next((place for place, part in enumerate(given) if part), len(given) - 1)
    return version >= floor and version[: fixed + 1] == floor[: fixed + 1]


def direct_requirement(manifest: dict, crate: str) -> str:
    """Return the registry requirement of one crate in the root manifest."""
    tables = [manifest.get("workspace", {}).get("dependencies", {}), manifest.get("dependencies", {})]
    for table in tables:
        spec = table.get(crate)
        if isinstance(spec, dict):
            spec = None if spec.get("workspace") else spec.get("version")
        if isinstance(spec, str):
            return spec
    raise ChainError(f"{crate} has no registry requirement in the root Cargo.toml")


def with_requirement(manifest: dict, crate: str, old: str, new: str) -> dict:
    """Return the manifest with one crate's requirement changed in every dependency table."""
    changed = copy.deepcopy(manifest)
    scopes = [changed, changed.get("workspace", {}), *changed.get("target", {}).values()]
    for table in (scope.get(kind, {}) for scope in scopes for kind in ("dependencies", "dev-dependencies", "build-dependencies")):
        if table.get(crate) == old:
            table[crate] = new
        elif isinstance(table.get(crate), dict) and table[crate].get("version") == old:
            table[crate]["version"] = new
    return changed


def rewrite_requirement(text: str, crate: str, old: str, new: str) -> str:
    """Change one crate's requirement and leave every other byte alone."""
    key, value = rf"[\"']?{re.escape(crate)}[\"']?", rf"(?P<quote>[\"']){re.escape(old)}(?P=quote)"
    field = r"version\s*=\s*"
    # In [dependencies]: crate = "1", crate = { version = "1" } or crate.version = "1"
    entry = re.compile(rf"(?P<head>\s*{key}(?:\s*\.\s*{field}|\s*=\s*(?:\{{.*?\b{field})?)){value}")
    # In [dependencies.crate]: version = "1"
    own_field = re.compile(rf"(?P<head>\s*{field}){value}")
    forms = {"dependencies": entry, "crate": own_field}
    lines, section = text.splitlines(keepends=True), ""
    for number, line in enumerate(lines):
        if header := re.match(r"\s*\[(.+)\]\s*(?:#.*)?$", line):
            section = "dependencies" if header[1].strip().endswith("dependencies") else ""
            if re.search(rf"dependencies\s*\.\s*{key}\s*$", header[1]):
                section = "crate"
        elif section and (match := forms[section].match(line)):
            lines[number] = f"{match['head']}{match['quote']}{new}{match['quote']}{line[match.end():]}"
    changed = "".join(lines)
    # Whatever the text looks like, the parsed manifest must differ in this requirement only.
    if tomllib.loads(changed) != with_requirement(tomllib.loads(text), crate, old, new):
        raise ChainError(f"cannot change only the {crate} requirement {old} in Cargo.toml; update it by hand")
    return changed


def hours_since(moment: str, now: datetime) -> float:
    """Return the hours since a publication; an unknown time counts as long ago."""
    if not moment:
        return float("inf")
    return (now - datetime.fromisoformat(moment.replace("Z", "+00:00"))).total_seconds() / 3600


def open_or_closed(repository: str, state: str, github: Fetch) -> list[dict]:
    """Return every pull request into main in this state, most recently updated first."""
    # Read every page: an old one counts as much as a new one.
    found: list[dict] = []
    for number in itertools.count(1):
        page = github(f"/repos/{repository}/pulls?state={state}&base=main&sort=updated&direction=desc"
                      f"&per_page={PAGE_SIZE}&page={number}")
        found += page
        if len(page) < PAGE_SIZE:
            return found


def release_in_progress(owner: str, repository: str, live: dict[str, Version], github: Fetch) -> str:
    """Say which release of an upstream is proposed or merged but not yet live."""
    where = f"/repos/{owner}/{repository}"
    for pull in open_or_closed(f"{owner}/{repository}", "open", github):
        head = pull["head"]
        if head["ref"].startswith("automation/release") and (head["repo"] or {}).get("full_name") == f"{owner}/{repository}":
            return f"{repository} has release pull request #{pull['number']} open"
    # Between the release merge and the tag there is neither a pull request nor
    # a tag, but main already holds the new version.
    manifest = tomllib.loads(base64.b64decode(github(f"{where}/contents/Cargo.toml?ref=main")["content"]).decode())
    text = manifest.get("package", {}).get("version")
    if not isinstance(text, str):
        text = manifest.get("workspace", {}).get("package", {}).get("version", "")
    # Crates in one repository can have versions of their own. The root version
    # belongs to the root package, or else to the crates that share the highest one.
    newest = live.get(manifest.get("package", {}).get("name", ""), max(live.values()))
    if (version := stable(text)) and version > newest:
        return f"{repository} v{text} is merged but not on crates.io yet"
    return ""


def chain_pulls(repository: str, state: str, github: Fetch) -> list[dict]:
    """Return this repository's own chain pull requests, most recently updated first."""
    return [pull for pull in open_or_closed(repository, state, github) if pull["head"]["ref"].startswith(BRANCH_PREFIX)
            and (pull["head"]["repo"] or {}).get("full_name") == repository]


def refused_versions(repository: str, github: Fetch) -> set[str]:
    """Return each ``crate@version`` whose pull request a person closed unmerged."""
    refused: set[str] = set()
    for pull in chain_pulls(repository, "closed", github):
        body = pull.get("body") or ""
        if not pull.get("merged_at") and REPLACED not in body and (match := TARGETS.search(body)):
            refused.update(match[1].split())
    return refused


def published_packages(root: Path) -> list[tuple[str, str]]:
    """Return the name and version of each package Cargo.lock takes from crates.io.

    The same version from Git, a path or another registry is a different package.
    """
    packages = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))["package"]
    return [(package["name"], package["version"]) for package in packages if package.get("source") in CRATES_IO]


def locked_version(root: Path, crate: str, manifest: dict) -> str:
    """Return the stable crates.io version of a crate that this repository itself uses.

    Cargo.lock also holds an incompatible version when another dependency
    still needs it. Only one of them can satisfy the root requirement.
    """
    locked = [version for name, version in published_packages(root) if name == crate]
    if len(locked) > 1:
        requirement = direct_requirement(manifest, crate)
        locked = [text for text in locked if (version := stable(text)) and accepts(requirement, version)]
    if len(locked) != 1 or stable(locked[0]) is None:
        raise ChainError(f"expected one stable crates.io version of {crate} in Cargo.lock, found {locked}")
    return locked[0]


def update_for(crate: str, locked: str, usable: dict[Version, Published], manifest: dict, refused: set[str]) -> Update | None:
    """Return the move to the newest version, or None when the lockfile has it."""
    current, target = stable(locked), max(usable)
    if current is None or target <= current:
        return None
    # The wait counts from the first version this repository has neither taken nor refused.
    published = min((found.moment for version, found in usable.items()
                     if version > current and f"{crate}@{found.text}" not in refused), default=usable[target].moment)
    accepted = accepts(direct_requirement(manifest, crate), target)
    return Update(crate, locked, usable[target].text, published, "" if accepted else ".".join(map(str, target)))


def make_plan(
    root: Path, caller: str, listed: dict[str, tuple[str, ...]], *,
    index: Fetch, github: Fetch, now: datetime, max_wait_hours: float,
) -> Plan:
    """Compare the lockfile with crates.io and decide what to do now."""
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    # Open before closed, so a pull request closed in between is seen as closed, now or by propose.
    opened = tuple(map(itemgetter("number"), chain_pulls(caller, "open", github)))
    owner, refused = caller.split("/")[0], refused_versions(caller, github)
    known = {"open_pulls": opened, "refused": tuple(sorted(refused))}
    updates, busy, skipped = [], [], []
    for repository, crates in listed.items():
        live = {}
        for crate in crates:
            usable = usable_versions(index(index_path(crate)))
            live[crate] = max(usable)
            update = update_for(crate, locked_version(root, crate, manifest), usable, manifest, refused)
            if update is not None and f"{crate}@{update.target}" in refused:
                skipped.append(f"{crate} {update.target} was proposed and closed; waiting for its next version")
            elif update is not None:
                updates.append(update)
        # Without a wait the answer changes nothing, and an unreachable upstream must not stop an urgent fix.
        if max_wait_hours > 0 and (reason := release_in_progress(owner, repository, live, github)):
            busy.append(reason)
    if not updates:
        return Plan("retire" if opened else "none", (), ("nothing new to move to", *skipped, *busy), **known)
    waited = max(hours_since(update.published_at, now) for update in updates)
    if busy and waited < max_wait_hours:
        return Plan("wait", tuple(updates), (*busy, f"waited {waited:.0f} of at most {max_wait_hours:.0f} hours"), **known)
    return Plan("propose", tuple(updates), (*skipped, *(f"not waiting any longer: {reason}" for reason in busy)), **known)


def apply(root: Path, plan: Plan) -> None:
    """Write the new requirements and lock exactly the planned versions."""
    manifest = root / "Cargo.toml"
    parsed = tomllib.loads(manifest.read_text(encoding="utf-8"))
    for update in plan.updates:
        if update.new_requirement:
            old = direct_requirement(parsed, update.crate)
            text = rewrite_requirement(manifest.read_text(encoding="utf-8"), update.crate, old, update.new_requirement)
            manifest.write_text(text, encoding="utf-8")

    def cargo_update(*arguments: str, check: bool) -> None:
        subprocess.run(  # nosec B603 B607: resolution only; cargo update builds and runs nothing
            ["cargo", "update", "--manifest-path", str(manifest), *arguments], check=check)

    # Every manifest edit has to be in place before the first lockfile resolution.
    parsed = tomllib.loads(manifest.read_text(encoding="utf-8"))
    if any(update.new_requirement for update in plan.updates):
        # Resolve only the changed requirements. An exact update would also move
        # another dependency that still needs the old version, and fail.
        cargo_update("--workspace", check=True)

    def behind() -> list[Update]:
        return [update for update in plan.updates if locked_version(root, update.crate, parsed) != update.target]

    # Cargo refuses an exact update while another crate still needs the old
    # version, so go round again for as long as that moves something.
    waiting = behind()
    while waiting:
        for update in waiting:
            if (held := locked_version(root, update.crate, parsed)) != update.target:
                cargo_update("--package", f"{update.crate}@{held}", "--precise", update.target, check=False)
        before, waiting = waiting, behind()
        if len(waiting) >= len(before):
            raise ChainError(f"Cargo.lock did not move to the planned version of {', '.join(update.crate for update in waiting)}")


class Trial:
    """Apply sets of planned updates to the original files, and keep the files of the last set that worked."""

    def __init__(self, root: Path, plan: Plan) -> None:
        self.root, self.plan = root, plan
        self.original = self.accepted = {name: (root / name).read_bytes() for name in FILES}
        self.before = set(published_packages(root))

    def write(self, files: dict[str, bytes]) -> None:
        """Put these files in place."""
        for name, content in files.items():
            (self.root / name).write_bytes(content)

    def problem(self, updates: tuple[Update, ...]) -> str:
        """Say why these updates cannot be proposed together, or nothing."""
        self.write(self.original)
        try:
            apply(self.root, replace(self.plan, updates=updates))
        except ChainError as error:
            return f"is held: {error}"
        except subprocess.CalledProcessError:
            return "is held: Cargo cannot resolve it with the other versions"
        added = {f"{name}@{version}" for name, version in set(published_packages(self.root)) - self.before}
        if found := sorted(added & set(self.plan.refused)):
            return f"needs {', '.join(found)}, {CLOSED}"
        self.accepted = {name: (self.root / name).read_bytes() for name in FILES}
        return ""

    def largest(self) -> tuple[tuple[Update, ...], bool]:
        """Return the most updates that work without the others, and whether the search was complete."""
        # Some updates can only move together, so try sets of them, largest first.
        every = self.plan.updates
        smaller = itertools.chain.from_iterable(itertools.combinations(every, size) for size in range(len(every) - 1, 0, -1))
        kept = next((updates for updates in itertools.islice(smaller, MAX_TRIALS) if not self.problem(updates)), ())
        return kept, bool(kept) or next(smaller, None) is None

    def extend(self, kept: tuple[Update, ...]) -> tuple[tuple[Update, ...], dict[Update, str]]:
        """Add each other update that works beside these, and return the rest with their reasons."""
        while True:
            held = {}
            for update in self.plan.updates:
                if update in kept:
                    continue
                if reason := self.problem((*kept, update)):
                    held[update] = reason
                else:
                    kept = (*kept, update)
                    break
            else:
                return kept, held


def apply_accepted(root: Path, plan: Plan) -> Plan:
    """Apply the plan without the updates that Cargo cannot resolve or that bring back a closed version.

    An update can require a closed version of another crate. Cargo then selects
    it although it was never planned, so compare the whole resolved lockfile.
    """
    trial = Trial(root, plan)
    if not trial.problem(plan.updates):
        return plan
    kept, complete = trial.largest()
    # After a complete search this only finds the reasons.
    kept, held = trial.extend(kept)
    reasons = [f"{update.crate} {update.target} {reason}" for update, reason in held.items()]
    if not kept and not any(CLOSED in reason for reason in reasons):
        raise ChainError("; ".join(reasons))
    if not complete:
        reasons.insert(0, f"stopped after {MAX_TRIALS} combinations, so updates that only move together can be missing")
    # Write the files that were checked. Resolving again could select something newer.
    trial.write(trial.accepted)
    return replace(plan, action="propose" if kept else "wait", updates=kept, reasons=(*plan.reasons, *reasons))


def branch_for(plan: Plan) -> str:
    """Name the branch after its target versions, so equal plans share it."""
    targets = "\n".join(sorted(f"{update.crate}@{update.target}" for update in plan.updates))
    return BRANCH_PREFIX + hashlib.sha256(targets.encode()).hexdigest()[:12]


def title_for(plan: Plan) -> str:
    """``fix(deps)`` makes the merge propose a release of this repository too."""
    if len(plan.updates) == 1:
        return f"fix(deps): update {plan.updates[0].crate} to {plan.updates[0].target}"
    return f"fix(deps): update {len(plan.updates)} ThreatFlux crates"


def body_for(plan: Plan) -> str:
    """Describe the update for the reviewer."""
    rows = "\n".join(
        f"| `{update.crate}` | {update.current} | {update.target} | "
        f"{'changed: may need code changes' if update.new_requirement else 'unchanged'} |" for update in plan.updates
    )
    notes = "".join(f"\n- {reason}" for reason in plan.reasons)
    return (
        "These ThreatFlux crates are published on crates.io, so this repository can now move to them.\n\n"
        f"| Crate | From | To | Requirement in Cargo.toml |\n| --- | --- | --- | --- |\n{rows}\n"
        + (f"\nOther upstream releases:{notes}\n" if notes else "")
        + "\nOpened by the crate update chain. Newer versions replace this pull request. "
        "Close it to skip these versions.\n\n"
        f"<!-- crate-chain: {' '.join(f'{update.crate}@{update.target}' for update in plan.updates)} -->\n"
    )


class Client:
    """A small JSON client for one HTTPS host that never follows redirects."""

    def __init__(self, host: str, token: str = "") -> None:  # nosec B107: empty means anonymous
        self.host = host
        self.headers = {"User-Agent": "ThreatFlux-crate-chain", "Accept": "application/vnd.github+json"}
        if token:
            self.headers["Authorization"] = f"Bearer {token}"

    def send(self, method: str, route: str, payload: object = None, allow: tuple[int, ...] = ()) -> tuple[int, bytes]:
        """Send one request and return its status and body."""
        connection = http.client.HTTPSConnection(self.host, timeout=30, context=ssl.create_default_context())
        try:
            body = None if payload is None else json.dumps(payload)
            connection.request(method, route, body=body, headers=self.headers)
            response = connection.getresponse()
            data = response.read()
        except (OSError, http.client.HTTPException) as error:
            raise ChainError(f"{method} {self.host} failed: {type(error).__name__}") from None
        finally:
            connection.close()
        if response.status >= 300 and response.status not in allow:
            raise ChainError(f"{method} {self.host}{route.split('?')[0]} returned HTTP {response.status}")
        return response.status, data

    def json(self, route: str) -> object:
        """GET one JSON document."""
        return json.loads(self.send("GET", route)[1])

    def json_lines(self, route: str) -> object:
        """GET one newline-delimited JSON document, as the sparse index serves it."""
        return [json.loads(line) for line in self.send("GET", route)[1].splitlines() if line.strip()]


def retire(where: str, listed: list[dict], reason: str, api: Client) -> None:
    """Close outdated chain pull requests, marked so they do not count as refused."""
    for number in map(itemgetter("number"), listed):
        pull = api.json(f"{where}/pulls/{number}")
        if pull["state"] != "open":
            continue  # A person closed it just now, and that close has to count.
        api.send("PATCH", f"{where}/pulls/{number}",
                 {"state": "closed", "body": f"{pull.get('body') or ''}\n{reason}\n\n{REPLACED}\n"})


def outdated(plan: Plan, repository: str, base: str, api: Client) -> str:
    """Say what changed since the plan was made, if anything did."""
    if api.json(f"/repos/{repository}/git/ref/heads/main")["object"]["sha"] != base:
        return "main moved while this run was working"
    own = chain_pulls(repository, "open", api.json)
    if changed := sorted({pull["number"] for pull in own} ^ set(plan.open_pulls)):
        return f"#{', #'.join(map(str, changed))} opened or closed after this plan was made"
    # A parallel run's pull request can open and be closed without this plan ever seeing it.
    if refused_versions(repository, api.json) != set(plan.refused):
        return "a proposal was declined after this plan was made"
    return ""


def propose(root: Path, repository: str, plan: Plan, base: str, api: Client) -> str:
    """Open the pull request unless it is already open, then retire older ones."""
    where, own = f"/repos/{repository}", chain_pulls(repository, "open", api.json)
    # A plan is only valid for the state it was made from, so check that before any write.
    if reason := outdated(plan, repository, base, api):
        return f"{reason}; the next run decides afresh"
    if plan.action == "retire":
        retire(where, own, "Closed: main no longer needs these versions.", api)
        return f"closed {len(own)} outdated pull request(s)"
    same = branch_for(plan)
    current = next((pull for pull in own if pull["head"]["ref"].startswith(same)), None)
    # `mergeable` is null while GitHub computes it; only an actual conflict counts.
    if current is not None and api.json(f"{where}/pulls/{current['number']}")["mergeable"] is not False:
        others = [pull for pull in own if pull is not current]
        retire(where, others, f"Replaced by #{current['number']}.", api)
        return f"#{current['number']} already proposes these versions; leaving it and its approvals alone"

    def created(route: str, payload: object) -> dict:
        return json.loads(api.send("POST", f"{where}{route}", payload)[1])

    tree = [{"path": name, "mode": "100644", "type": "blob", "sha": created("/git/blobs", {
        "encoding": "base64", "content": base64.b64encode((root / name).read_bytes()).decode()})["sha"]} for name in FILES]
    parent = api.json(f"{where}/git/commits/{base}")
    tree_sha = created("/git/trees", {"base_tree": parent["tree"]["sha"], "tree": tree})["sha"]
    # GitHub signs commits that an App makes through this API.
    commit = created("/git/commits", {"message": title_for(plan), "tree": tree_sha, "parents": [base]})["sha"]
    # Named after its base and content, so an existing branch never has to move under a reviewer.
    branch = f"{same}-{base[:7]}-{tree_sha[:12]}"
    status, _ = api.send("POST", f"{where}/git/refs", {"ref": f"refs/heads/{branch}", "sha": commit}, allow=(422,))
    # An earlier run may have stopped between the branch and the pull request.
    if status == 422 and api.json(f"{where}/commits/{branch}")["commit"]["tree"]["sha"] != tree_sha:
        raise ChainError(f"branch {branch} exists with other content; delete it to let the chain continue")
    # Look once more: a close or a parallel run since the first check has to count.
    if reason := outdated(plan, repository, base, api):
        return f"{reason}; the next run decides afresh"
    number = created("/pulls", {"title": title_for(plan), "body": body_for(plan), "head": branch, "base": "main"})["number"]
    retire(where, own, f"Replaced by #{number}.", api)
    return f"opened #{number}"


def load_plan(path: Path) -> Plan:
    """Read the plan an earlier step wrote."""
    data = json.loads(path.read_text(encoding="utf-8"))
    return Plan(data["action"], tuple(Update(**update) for update in data["updates"]), tuple(data["reasons"]),
                tuple(data["open_pulls"]), tuple(data["refused"]))


def main() -> int:
    """Run one phase. Only ``propose`` needs a token that can write."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("phase", choices=("plan", "propose"))
    parser.add_argument("--root", type=Path, default=Path("."))
    parser.add_argument("--repository", required=True)
    parser.add_argument("--plan-file", type=Path, required=True)
    parser.add_argument("--max-wait-hours", type=float, default=72)
    parser.add_argument("--base", default="")
    arguments = parser.parse_args()
    if not REPOSITORY.fullmatch(arguments.repository):
        raise ChainError("expected an owner/repository name")
    api = Client("api.github.com", os.environ.get("GH_TOKEN", ""))
    if arguments.phase == "propose":
        if not re.fullmatch(r"[0-9a-f]{40}", arguments.base):
            raise ChainError("--base must be a full commit SHA")
        print(propose(arguments.root, arguments.repository, load_plan(arguments.plan_file), arguments.base, api))
        return 0
    plan = make_plan(
        arguments.root, arguments.repository, upstreams(os.environ["UPSTREAMS"]),
        index=Client("index.crates.io").json_lines, github=api.json, now=datetime.now(UTC),
        max_wait_hours=arguments.max_wait_hours,
    )
    if plan.action == "propose":
        plan = apply_accepted(arguments.root, plan)
    print(f"{plan.action}:")
    for line in (*(f"{update.crate} {update.current} -> {update.target}" for update in plan.updates), *plan.reasons):
        print(f"  {line}")
    arguments.plan_file.write_text(json.dumps(asdict(plan)), encoding="utf-8")
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a", encoding="utf-8") as handle:
            handle.write(f"action={plan.action}\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

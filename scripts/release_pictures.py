#!/usr/bin/env python3
"""Show on a release pull request what the release changes in the programs.

``plan`` names the commit before the release and says whether its pictures are
still missing. It runs before any code of the repository does.

``publish`` draws the output that ``capture_release_output.py`` recorded and puts
both pictures in one comment on the pull request. It treats that output as data:
it checks its shape, runs nothing from the repository and adds nothing to the
release branch, whose commit has to stay exactly as it was proposed.

The pictures are stored in the repository under ``refs/release-pictures/``. Such
a ref is not a branch or a tag: it starts no workflow, a normal clone does not
fetch it, and a branch cleanup does not remove it.

Only the comment for the current commit counts. A later commit replaces the
comment, and a failed capture replaces it with a note that says so.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shlex

# B404: gh runs as an argv list built from validated inputs, never via a shell.
import subprocess  # nosec B404
import sys
from collections.abc import Callable
from dataclasses import dataclass, replace
from pathlib import Path

# The workflow runs this isolated (-I), which leaves the script's own folder out.
sys.path.insert(0, str(Path(__file__).resolve().parent))

from capture_release_output import COMMIT, MAX_COMMANDS, MAX_OUTPUT, CaptureError, parse_commands  # noqa: E402
from terminal_picture import MAX_LINES, Line, draw, wrap  # noqa: E402

MARKER = "<!-- release-pictures"
# The account behind the workflow's own token. A marker in anyone else's comment is ignored.
AUTHOR = "github-actions[bot]"
PAGE_SIZE = 100
MAX_PAGES = 20
# GitHub takes 65,536 characters in a comment.
MAX_COMMENT = 65_536
RUN_ROOM = 32
MAX_TRANSCRIPT = 24_000
LEFT_OUT = "[the rest is left out]"
MAX_COMMAND_LINES = 8
MAX_CAPTURE_FILE = 8 * 1024 * 1024
REPOSITORY = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
SIDES = ("before", "after")
Api = Callable[..., object]


class PicturesError(RuntimeError):
    """The pictures could not be planned or published."""


@dataclass(frozen=True)
class Target:
    """The release pull request, the two commits it compares, the mark of what to show of them and the run."""

    repository: str
    pull: int
    base: str
    head: str
    request: str = ""
    run: str = ""

    @property
    def where(self) -> str:
        """Return the API route of the repository."""
        return f"repos/{self.repository}"


def github(method: str, route: str, payload: object = None) -> object:
    """Send one API request with the token of the job."""
    command = ["gh", "api", "--method", method, route]
    if payload is not None:
        command += ["--input", "-"]
    # B603, B607: fixed executable and an argv list; routes hold validated values.
    result = subprocess.run(  # nosec B603 B607  # nosemgrep: dangerous-subprocess-use-audit
        command, input=None if payload is None else json.dumps(payload), capture_output=True, text=True, check=False,
    )
    if result.returncode != 0:
        raise PicturesError(f"{method} {route.partition('?')[0]} failed: {result.stderr.strip()[:300]}")
    return json.loads(result.stdout) if result.stdout.strip() else None


def own_comment(target: Target, api: Api) -> dict | None:
    """Return this script's comment on the pull request."""
    for page in range(1, MAX_PAGES + 1):
        comments = api("GET", f"{target.where}/issues/{target.pull}/comments?per_page={PAGE_SIZE}&page={page}")
        for comment in comments:
            login = (comment["user"] or {}).get("login")  # A deleted account leaves no user.
            if login == AUTHOR and comment["body"].startswith(MARKER):
                return comment
        if len(comments) < PAGE_SIZE:
            return None
    raise PicturesError(f"pull request #{target.pull} has too many comments to look through")


def done_marker(target: Target) -> str:
    """Return the first line of the comment that holds the pictures of a commit."""
    return f"{MARKER} {target.head} {target.request} -->"


def request_of(args: argparse.Namespace) -> str:
    """Return a mark of what the pictures show, so that a corrected request gets new ones."""
    request = [parse_commands(args.commands), args.build, args.packages]
    return hashlib.sha256(json.dumps(request).encode()).hexdigest()[:16]


def has_pictures(target: Target, comment: dict | None) -> bool:
    """Say whether this comment holds the requested pictures of the commit."""
    return comment is not None and comment["body"].startswith(done_marker(target))


def run_marker(target: Target) -> str:
    """Return the line that says which run wrote the comment, as ``<run>-<attempt>``."""
    return f"{MARKER}-run {target.head} {target.run} -->"


def is_superseded(target: Target, comment: dict | None) -> bool:
    """Say whether a later run already reported on this commit. Its request is the newer one."""
    pattern = run_marker(replace(target, run=r"(\d+)-(\d+)"))
    written = re.search(pattern, comment["body"]) if comment else None
    return written is not None and [*map(int, written.groups())] > [*map(int, target.run.split("-"))]


def parent_of(repository: str, head: str, api: Api) -> str:
    """Return the commit a release proposal was built on, which is its first parent."""
    parents = api("GET", f"repos/{repository}/git/commits/{head}")["parents"]
    if not parents:
        raise PicturesError(f"{head} has no parent to compare with")
    return parents[0]["sha"]


def is_current(target: Target, api: Api) -> bool:
    """Say whether the pull request is open and still proposes this commit."""
    pull = api("GET", f"{target.where}/pulls/{target.pull}")
    return pull["state"] == "open" and pull["head"]["sha"] == target.head


def read_capture(path: Path, commands: list[str]) -> dict[str, list[dict[str, str]]]:
    """Read the recorded output and accept nothing but text in the expected shape."""
    if path.stat().st_size > MAX_CAPTURE_FILE:
        raise PicturesError("the recorded output is too large")
    runs = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(runs, dict) or set(runs) != set(SIDES):
        raise PicturesError("the recorded output does not have both sides")
    for side in SIDES:
        entries = runs[side]
        if not isinstance(entries, list) or len(entries) > MAX_COMMANDS:
            raise PicturesError(f"the recorded output {side} the release is not a list of commands")
        for entry in entries:
            if not isinstance(entry, dict) or set(entry) != {"command", "output", "ended"}:
                raise PicturesError("a recorded command does not have the expected fields")
            if not all(isinstance(value, str) and len(value) <= 2 * MAX_OUTPUT for value in entry.values()):
                raise PicturesError("a recorded command holds something other than text")
        if [entry["command"] for entry in entries] != commands:
            raise PicturesError(f"the recorded commands {side} the release are not the requested ones")
    return runs


def shares(sizes: list[int], room: int) -> list[int]:
    """Divide the room among outputs of these sizes. What a short one leaves goes to the longer ones."""
    given = [0] * len(sizes)
    for done, index in enumerate(sorted(range(len(sizes)), key=sizes.__getitem__)):
        given[index] = min(sizes[index], max(room, 0) // (len(sizes) - done))
        room -= given[index]
    return given


def command_lines(command: str) -> list[Line]:
    """Return the lines of a command. Ten long ones have to fit with how they ended."""
    lines = wrap(Line(f"$ {command}", "command"))
    if len(lines) <= MAX_COMMAND_LINES:
        return lines
    return [*lines[: MAX_COMMAND_LINES - 1], Line("[the whole command is in the text below]", "note")]


def picture(side: str, target: Target, runs: list[dict[str, str]]) -> bytes:
    """Draw all commands of one side. Long output is shortened, never a command or how it ended."""
    frames = [(command_lines(run["command"]), wrap(Line(f"[{run['ended']}]", "note"))) for run in runs]
    outputs = [[part for text in run["output"].splitlines() for part in wrap(Line(text))] for run in runs]
    # Each command can also need an empty line and the note about what is left out.
    room = MAX_LINES - sum(len(command) + len(ended) + 2 for command, ended in frames)
    lines: list[Line] = []
    for (command, ended), output, shown in zip(frames, outputs, shares([*map(len, outputs)], room), strict=True):
        lines += [Line("")] if lines else []
        lines += [*command, *output[:shown]]
        if shown < len(output):
            lines.append(Line(f"[{len(output) - shown} more lines are left out of the picture]", "note"))
        lines += ended
    commit = f"base {target.base[:12]}" if side == "before" else f"head {target.head[:12]}"
    return draw(side, f"{side.upper()}  {target.repository} #{target.pull}  {commit}", lines)


def store(target: Target, pictures: dict[str, bytes], api: Api) -> str:
    """Store the pictures as one commit without a parent and return that commit."""
    entries = []
    for side, png in pictures.items():
        blob = api("POST", f"{target.where}/git/blobs", {"content": base64.b64encode(png).decode(), "encoding": "base64"})
        entries.append({"path": f"{side}.png", "mode": "100644", "type": "blob", "sha": blob["sha"]})
    tree = api("POST", f"{target.where}/git/trees", {"tree": entries})
    message = f"docs(release): pictures for #{target.pull} at {target.head}"
    commit = api("POST", f"{target.where}/git/commits", {"message": message, "tree": tree["sha"], "parents": []})
    # A commit that no ref holds can disappear. Each one has its own ref, so none is ever
    # moved, also when several jobs of a run ask for different pictures.
    ref = f"refs/release-pictures/{target.pull}/{target.head}/{target.run}-{commit['sha']}"
    api("POST", f"{target.where}/git/refs", {"ref": ref, "sha": commit["sha"]})
    return commit["sha"]


def fence_for(text: str) -> str:
    """Return a code fence that the text cannot close."""
    return "`" * max(3, 1 + max(map(len, re.findall(r"`+", text)), default=0))


def code_span(text: str) -> str:
    """Show one line of text as code, whatever Markdown is in it."""
    fence = "`" * (1 + max(map(len, re.findall(r"`+", text)), default=0))
    return f"{fence} {text} {fence}" if "`" in text else f"`{text}`"


def transcript(side: str, runs: list[dict[str, str]]) -> str:
    """Return the same output as text, for anyone who cannot see the picture."""
    def write(outputs: list[str]) -> str:
        return "\n\n".join(
            "\n".join(filter(None, (f"$ {run['command']}", output, f"[{run['ended']}]")))
            for run, output in zip(runs, outputs, strict=True)
        )

    outputs = [run["output"] for run in runs]
    # A fence has to be longer than any run of backticks in the text, and counts twice.
    limit = max(MAX_TRANSCRIPT - 2 * len(fence_for(write(outputs))), MAX_TRANSCRIPT // 3)
    # Every command and how it ended stay. Only the output is shortened.
    room = limit - len(write([LEFT_OUT] * len(runs))) - len(runs)
    text = write([
        output if shown == len(output) else f"{output[:shown]}\n{LEFT_OUT}".lstrip("\n")
        for output, shown in zip(outputs, shares([*map(len, outputs)], room), strict=True)
    ])
    fence = fence_for(text)
    return f"{side.capitalize()}:\n\n{fence}text\n{text}\n{fence}"


def pictures_comment(target: Target, commit: str, runs: dict[str, list[dict[str, str]]], build: str, run_url: str) -> str:
    """Write the comment that shows both pictures."""
    # This address also works in a private repository, for everyone who can read it.
    address = f"https://github.com/{target.repository}/raw/{commit}"
    return f"""{done_marker(target)}
{run_marker(target)}
### Before and after this release

Both commits were built with {code_span(f"cargo build --locked {build}".strip())} in [this run]({run_url}), and the same commands ran in an empty folder without settings or keys.

**Before** (base {target.base})

![Output before this release]({address}/before.png)

**After** (head {target.head})

![Output after this release]({address}/after.png)

<details>
<summary>The same output as text</summary>

{transcript("before", runs["before"])}

{transcript("after", runs["after"])}

</details>

A new commit on this pull request gets new pictures.
"""


def failure_comment(target: Target, reason: str, run_url: str) -> str:
    """Write the comment that says there are no pictures."""
    return f"""{MARKER} missing -->
{run_marker(target)}
### No before and after pictures for this release

**The pictures for {target.head} could not be made:** {reason}. [This run]({run_url}) has the details.

The release proposal itself is complete and unchanged. Run all jobs of that run again to retry, or add the pictures by hand.
"""


def write_comment(target: Target, body: str, api: Api) -> bool:
    """Create or replace the comment, unless the pull request has moved on."""
    previous = own_comment(target, api)
    # Asked last, so that an older run does not replace the pictures of a newer commit.
    if not is_current(target, api):
        return False
    if previous is None:
        api("POST", f"{target.where}/issues/{target.pull}/comments", {"body": body})
    else:
        api("PATCH", f"{target.where}/issues/comments/{previous['id']}", {"body": body})
    return True


def why_not(target: Target, shown: dict | None, api: Api) -> str:
    """Say why this run has nothing to report, or return nothing."""
    if not is_current(target, api):
        return f"#{target.pull} no longer proposes {target.head}; its next run makes the pictures"
    if is_superseded(target, shown):
        return f"A later run already reported on {target.head}"
    return ""


def confirm(target: Target, shown: dict, api: Api) -> None:
    """Say in the comment that this run wants the same pictures, so that no older one replaces them."""
    written = run_marker(replace(target, run=r"\d+-\d+"))
    body = re.sub(written, run_marker(target), shown["body"], count=1)
    if body != shown["body"]:
        api("PATCH", f"{target.where}/issues/comments/{shown['id']}", {"body": body})


def plan(args: argparse.Namespace, api: Api = github) -> int:
    """Report the two commits and whether pictures are needed."""
    request = request_of(args)
    base = parent_of(args.repository, args.head, api)
    target = Target(args.repository, args.pull, base, args.head, request, args.run_id)
    shown = own_comment(target, api)
    reason = why_not(target, shown, api)
    needed = not reason and not has_pictures(target, shown)
    found = f"#{target.pull} already has" if has_pictures(target, shown) else f"#{target.pull} needs"
    print(reason or f"{found} the pictures of {target.head}")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        output.write(f"needed={str(needed).lower()}\nreport={str(not reason).lower()}\nbase={base}\n")
    return 0


def publish(args: argparse.Namespace, api: Api = github) -> int:
    """Put the pictures, or the reason why there are none, on the pull request."""
    target = Target(args.repository, args.pull, args.base, args.head, request_of(args), args.run_id)
    shown = own_comment(target, api)
    if reason := why_not(target, shown, api):
        print(reason)
        return 0
    if has_pictures(target, shown):
        confirm(target, shown, api)
        print(f"#{target.pull} already has the pictures of {target.head}")
        return 0
    try:
        if not args.captured:
            raise PicturesError("installing the packages, or building or running the programs, failed")
        runs = read_capture(args.capture, [shlex.join(command) for command in parse_commands(args.commands)])
        pictures = {side: picture(side, target, runs[side]) for side in SIDES}
        commit = store(target, pictures, api)
        body, failed = pictures_comment(target, commit, runs, args.build, args.run_url), ""
        # A later run with a longer number can take its place in the comment.
        if len(body) > MAX_COMMENT - RUN_ROOM:
            raise PicturesError("the comment with the commands is longer than GitHub allows")
    except (PicturesError, CaptureError, OSError, RecursionError, ValueError) as error:
        failed = str(error)
        body = failure_comment(target, failed, args.run_url)
    if not write_comment(target, body, api):
        print(f"#{target.pull} moved on while the pictures were made; its next run makes new ones")
        return 0
    if failed:
        print(f"::warning::Release pull request #{target.pull} has no pictures: {failed}")
    return 0


def commit_sha(text: str) -> str:
    """Accept a full commit SHA."""
    if not COMMIT.fullmatch(text):
        raise argparse.ArgumentTypeError("expected a full commit SHA")
    return text


def repository_name(text: str) -> str:
    """Accept owner/name."""
    if not REPOSITORY.fullmatch(text):
        raise argparse.ArgumentTypeError("expected owner/name")
    return text


def main() -> int:
    """Run one of the two steps."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    steps = parser.add_subparsers(dest="step", required=True)
    for name in ("plan", "publish"):
        step = steps.add_parser(name)
        step.add_argument("--repository", type=repository_name, required=True)
        step.add_argument("--pull", type=int, required=True)
        step.add_argument("--head", type=commit_sha, required=True)
        step.add_argument("--commands", required=True, help="commands to run, one per line")
        step.add_argument("--run-id", required=True, help="this run, as <run>-<attempt>")
        step.add_argument("--build", default="", help="extra arguments for cargo build")
        step.add_argument("--packages", default="", help="packages that the build or the programs need")
    step.add_argument("--base", type=commit_sha, required=True)
    step.add_argument("--captured", action="store_true", help="the capture succeeded")
    step.add_argument("--capture", type=Path, required=True)
    step.add_argument("--run-url", required=True)
    args = parser.parse_args()
    try:
        return plan(args) if args.step == "plan" else publish(args)
    except (PicturesError, CaptureError, OSError, RecursionError, ValueError) as error:
        print(f"::error::{error}")
        return 1


if __name__ == "__main__":
    sys.exit(main())

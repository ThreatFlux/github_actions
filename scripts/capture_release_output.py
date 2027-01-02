#!/usr/bin/env python3
"""Run a release's commands on the commit before it and on the release itself.

This builds and runs the code of the repository, so it belongs in a job without
secrets and without a write token. ``release_pictures.py`` draws the result in
another job.

Each commit is built from a clean copy of the checkout, with target, home and
temporary folders of its own, so that neither shows what the other one left. Each
command runs without a shell in empty folders of its own, with an environment that
holds nothing of the job. A command that keeps running, such as a server, is stopped like with Ctrl+C.
"""

from __future__ import annotations

import argparse
import contextlib
import json
import os
import re
import shlex
import shutil
import signal

# B404: git, cargo and the built programs run as argv lists, never via a shell.
import subprocess  # nosec B404
import sys
import tempfile
import threading
from pathlib import Path
from typing import IO

MAX_COMMANDS = 10
MAX_OUTPUT = 32 * 1024
CUT = "\n[the rest of the output is left out]"
# A release build of a large workspace on a small runner.
BUILD_TIMEOUT = 40 * 60
RUN_SECONDS = 10.0
COMMIT = re.compile(r"[0-9a-f]{40}")
PROGRAM = re.compile(r"[A-Za-z0-9][A-Za-z0-9_-]*")
# Colors, cursor movement, window titles and character sets, and then any other control character.
ESCAPES = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[PX^_][^\x1b]*\x1b\\|[ -/]*[0-~])")
# The last ones are invisible: joiners, emoji variants and changes of the text direction.
CONTROLS = re.compile(r"[\x00-\x08\x0b-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2060-\u2069\ufe00-\ufe0f\ufeff]")


class CaptureError(RuntimeError):
    """The output of the release could not be captured."""


def parse_commands(text: str) -> list[list[str]]:
    """Split the commands, one per line, into arguments. Blank lines and # lines are left out."""
    commands = []
    for line in map(str.strip, text.splitlines()):
        if not line or line.startswith("#"):
            continue
        try:
            arguments = shlex.split(line)
        except ValueError as error:
            raise CaptureError(f"cannot read the command {line!r}: {error}") from None
        if not PROGRAM.fullmatch(arguments[0]):
            raise CaptureError(f"{arguments[0]!r} is not the name of a program of this repository")
        commands.append(arguments)
    if not 0 < len(commands) <= MAX_COMMANDS:
        raise CaptureError(f"expected 1 to {MAX_COMMANDS} commands, found {len(commands)}")
    return commands


def clean(raw: bytes, folders: dict[str, str]) -> str:
    """Return the output as plain text, without the folders it ran in."""
    text = raw[:MAX_OUTPUT].decode("utf-8", "replace").replace("\r\n", "\n")
    text = ESCAPES.sub("", text).expandtabs(8)
    # A carriage return starts the line again, as progress bars do.
    text = "\n".join(line.rstrip("\r").rpartition("\r")[2] for line in text.split("\n"))
    text = CONTROLS.sub("", text)
    for folder, shown in folders.items():
        text = text.replace(folder, shown)
    # Expanded tabs count too: the publisher takes no longer text than this.
    if len(raw) > MAX_OUTPUT or len(text) > MAX_OUTPUT:
        text = text[:MAX_OUTPUT - len(CUT)] + CUT
    return text.rstrip()


def stop(process: subprocess.Popen, seconds: float) -> str:
    """Interrupt a program that is still running, and say how it ended."""
    os.killpg(process.pid, signal.SIGINT)
    try:
        process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGKILL)
        process.wait()
        return f"still running after {seconds:g} seconds, killed because it ignored Ctrl+C"
    return f"still running after {seconds:g} seconds, stopped with Ctrl+C"


def end_group(process: subprocess.Popen) -> None:
    """Kill what the program left running in its group, so that it cannot disturb the next one."""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(process.pid, signal.SIGKILL)


def keep_start(source: IO[bytes], kept: bytearray) -> None:
    """Read all output, so that the program never waits, but keep no more than a picture can show."""
    while chunk := source.read1(65536):
        kept += chunk[:max(0, MAX_OUTPUT + 1 - len(kept))]


def run(arguments: list[str], programs: dict[str, Path], root: Path, seconds: float) -> dict:
    """Run one command in folders of its own below ``root`` and return what it printed."""
    program = programs.get(arguments[0])
    if program is None:
        raise CaptureError(f"the build made no program named {arguments[0]}")
    home, work, temporary = root / "home", root / "work", root / "tmp"
    for folder in (home, work, temporary):
        folder.mkdir(parents=True)
    environment = {
        "PATH": "/usr/local/bin:/usr/bin:/bin", "HOME": str(home), "LANG": "C.UTF-8", "TERM": "dumb",
        "NO_COLOR": "1", "COLUMNS": "110", "TMPDIR": str(temporary),
    }
    # B603: the program is one this repository just built; its own job holds no secret.
    process = subprocess.Popen(  # nosec B603  # nosemgrep: dangerous-subprocess-use-audit
        [str(program), *arguments[1:]],  # nosemgrep: dangerous-subprocess-use-tainted-env-args
        cwd=work, env=environment, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        start_new_session=True,
    )
    raw = bytearray()
    reader = threading.Thread(target=keep_start, args=(process.stdout, raw), daemon=True)
    reader.start()
    note = ""
    try:
        process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        note = stop(process, seconds)
    finally:
        end_group(process)
    # Only a program that left the group can still hold the other end.
    reader.join(timeout=5)
    if not reader.is_alive():
        process.stdout.close()
    code = process.returncode
    names = {number.value: number.name for number in signal.Signals}
    ended = f"exit code {code}" if code >= 0 else f"ended by {names.get(-code, f'signal {-code}')}"
    shown = {str(work): ".", str(home): "~", str(temporary): "$TMPDIR", str(program.parent): "."}
    return {
        "command": shlex.join(arguments), "output": clean(bytes(raw), shown), "ended": f"{note}, {ended}" if note else ended,
    }


def execute(argv: list[str], source: Path, environment: dict[str, str]) -> str:
    """Run git or cargo in the checkout and return its standard output."""
    print(f"$ {shlex.join(argv)}", flush=True)
    # B603: fixed programs; the arguments come from the calling workflow.
    result = subprocess.run(  # nosec B603  # nosemgrep: dangerous-subprocess-use-audit
        argv,  # nosemgrep: dangerous-subprocess-use-tainted-env-args
        cwd=source, env=environment, stdout=subprocess.PIPE, text=True, check=False, timeout=BUILD_TIMEOUT,
    )
    if result.returncode != 0:
        raise CaptureError(f"{argv[0]} failed")
    return result.stdout


def built_programs(messages: str) -> dict[str, Path]:
    """Return the binaries that cargo reports, by name.

    Examples, tests and benchmarks can have the name of a binary, and cargo
    reports them in any order. They are not what a release ships.
    """
    programs: dict[str, tuple[str, Path]] = {}
    for message in (json.loads(line) for line in messages.splitlines() if line.startswith("{")):
        if message.get("reason") != "compiler-artifact" or not message.get("executable"):
            continue
        if "bin" not in message["target"]["kind"] or message["profile"]["test"]:
            continue
        # Two packages can even write to the same path, where the last one wins.
        program = message["package_id"], Path(message["executable"])
        name = program[1].name
        if programs.setdefault(name, program) != program:
            raise CaptureError(f"the build made more than one program named {name}")
    return {name: path for name, (_, path) in programs.items()}


def build_environment(commit: str, folder: Path) -> dict[str, str]:
    """Return the environment of a build, with folders of its own and without what it says about the run.

    Programs can have ``GITHUB_SHA`` in their version. In the job, this variable and
    others like it describe what started the run, which neither build may show.
    """
    kept = {"GITHUB_ACTIONS", "GITHUB_REPOSITORY", "GITHUB_SERVER_URL"}
    left_out = {"BASE", "HEAD", "COMMANDS", "BUILD"}
    environment = {
        name: value for name, value in os.environ.items()
        if name in kept or not (name.startswith(("GITHUB_", "XDG_")) or name in left_out)
    }
    # Both builds use the same toolchains and downloaded crates.
    for name, place in (("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")):
        environment.setdefault(name, str(Path.home() / place))
    for name, place in (("HOME", "home"), ("TMPDIR", "tmp")):
        (folder / place).mkdir()
        environment[name] = str(folder / place)
    # A repository can set the build folder apart from the target folder.
    target = str(folder / "target")
    return {
        **environment, "CARGO_TARGET_DIR": target, "CARGO_BUILD_BUILD_DIR": target, "GITHUB_SHA": commit,
        "CARGO_PROFILE_DEV_DEBUG": "0", "CARGO_INCREMENTAL": "0",
    }


def build(source: Path, commit: str, folder: Path, arguments: list[str]) -> dict[str, Path]:
    """Build one commit in a copy of the checkout and return the binaries that this build reports."""
    environment = build_environment(commit, folder)
    checkout = folder / "source"
    shutil.copytree(source, checkout, symlinks=True)
    execute(["git", "checkout", "--quiet", "--force", "--detach", commit], checkout, environment)
    execute(["git", "clean", "--quiet", "-ffdx"], checkout, environment)
    # These win over what the repository or the caller sets. Cargo refuses a second --target-dir.
    target = environment["CARGO_TARGET_DIR"]
    folders = ["--target-dir", target, "--config", f"build.build-dir={json.dumps(target)}"]
    messages = execute(
        ["cargo", "build", "--locked", "--message-format=json-render-diagnostics", *arguments, *folders], checkout, environment)
    return built_programs(messages)


def capture(source: Path, commits: dict[str, str], commands: list[list[str]], arguments: list[str],
            seconds: float = RUN_SECONDS) -> dict:
    """Return the output of every command before and after the release.

    Each commit has its own checkout and target folder. A build script can leave
    files in both that git ignores, and the other commit would show them as its own.
    """
    runs = {}
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve()
        for side, commit in commits.items():
            # The same path for both, because programs can have the one of their build in them.
            current = root / "release"
            current.mkdir()
            programs = build(source, commit, current, arguments)
            runs[side] = [
                run(command, programs, current / "runs" / str(number), seconds) for number, command in enumerate(commands)
            ]
            current.rename(root / side)
            # Two builds of a large project may not fit on the disk.
            shutil.rmtree(root / side / "target", ignore_errors=True)
    return runs


def main() -> int:
    """Capture both sides into one JSON file."""
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--source", type=Path, required=True, help="checkout that holds both commits")
    parser.add_argument("--base", required=True, help="commit that the release is based on")
    parser.add_argument("--head", required=True, help="commit of the release pull request")
    parser.add_argument("--commands", required=True, help="commands to run, one per line")
    parser.add_argument("--build", default="", help="extra arguments for cargo build")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        if not COMMIT.fullmatch(args.base) or not COMMIT.fullmatch(args.head):
            raise CaptureError("expected two full commit SHAs")
        commits = {"before": args.base, "after": args.head}
        runs = capture(args.source.resolve(), commits, parse_commands(args.commands), shlex.split(args.build))
    except (CaptureError, OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"::error::Could not capture the release output: {error}")
        return 1
    args.output.write_text(json.dumps(runs, indent=2), encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())

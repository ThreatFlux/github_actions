"""Run small programs the way the capture job runs a release's programs."""

import io
import json
import os
import shutil
import signal

# B404: git runs as a fixed argv list on a fixture repository.
import subprocess  # nosec B404
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

import capture_release_output as capture
from capture_release_output import CaptureError, clean, parse_commands, run

SHA = "a" * 40


class ParseTests(unittest.TestCase):
    def test_one_command_per_line(self):
        text = "\n# shows the version\nmy-cli --version\n  my-cli run 'two words'  \n"
        self.assertEqual(parse_commands(text), [["my-cli", "--version"], ["my-cli", "run", "two words"]])

    def test_only_programs_of_the_repository(self):
        for text in ("", "# nothing\n", "/bin/sh -c id", "../evil", "-x", "'' a", "a 'b", "a\n" * 11):
            with self.subTest(text=text), self.assertRaises(CaptureError):
                parse_commands(text)


class CleanTests(unittest.TestCase):
    def test_terminal_codes_go_and_text_stays(self):
        raw = b"\x1b[1;32mok\x1b[0m\tdone\r\n\x1b]0;title\x07next\n10%\r100%\n\x00bell\x07 \xe2\x80\xae\xff\n\n"
        self.assertEqual(clean(raw, {}), "ok      done\nnext\n100%\nbell �")

    def test_character_sets_and_device_strings_go_too(self):
        self.assertEqual(clean(b"\x1b(Ba\x1b7b\x1b8 \x1bP1$r0m\x1b\\c \x1b#8d\x1bce", {}), "ab c de")

    def test_folders_are_not_shown_and_long_output_is_cut(self):
        self.assertEqual(clean(b"at /srv/x/work/a.toml", {"/srv/x/work": "."}), "at ./a.toml")
        self.assertTrue(clean(b"x" * 100_000, {}).endswith("[the rest of the output is left out]"))

    def test_expanded_tabs_count_towards_the_limit(self):
        text = clean(b"\t" * 9000 + b"x", {})
        self.assertEqual(len(text), capture.MAX_OUTPUT)
        self.assertTrue(text.endswith("[the rest of the output is left out]"))


class RunTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.programs = {"demo": self.root / "target/demo"}
        (self.root / "target").mkdir()

    def program(self, body):
        """Write a program named demo."""
        path = self.programs["demo"]
        path.write_text(f"#!{sys.executable}\nimport os, signal, sys, time\n{body}\n", encoding="utf-8")
        path.chmod(0o755)

    def test_output_keeps_its_order_and_the_exit_code(self):
        self.program('print(sys.argv[1:], flush=True); print("no", file=sys.stderr, flush=True); sys.exit(3)')
        self.assertEqual(run(["demo", "a b"], self.programs, self.root, 30), {
            "command": "demo 'a b'", "output": "['a b']\nno", "ended": "exit code 3",
        })

    def test_a_signal_ends_a_program_with_or_without_a_name(self):
        for number, name in ((signal.SIGTERM, "SIGTERM"), (signal.SIGRTMIN + 2, f"signal {signal.SIGRTMIN + 2}")):
            with self.subTest(name=name):
                self.program(f"os.kill(os.getpid(), {int(number)})")
                self.assertEqual(run(["demo"], self.programs, self.root / name, 30)["ended"], f"ended by {name}")

    def test_a_program_can_open_its_output_again(self):
        self.program(
            "print('first', flush=True)\nwith open('/dev/stdout', 'w') as again: again.write('second\\n')\nprint('third')")
        self.assertEqual(run(["demo"], self.programs, self.root, 30)["output"], "first\nsecond\nthird")

    def test_endless_output_is_read_but_not_kept(self):
        self.program("line = b'x' * 99 + b'\\n'\nwhile True: os.write(1, line * 100)")
        kept = bytearray()
        with mock.patch.object(capture, "bytearray", return_value=kept, create=True):
            result = run(["demo"], self.programs, self.root, 1)
        self.assertEqual(len(kept), capture.MAX_OUTPUT + 1)
        self.assertTrue(result["output"].endswith(capture.CUT))
        self.assertIn("stopped with Ctrl+C", result["ended"])

    def test_a_program_sees_nothing_of_the_job(self):
        self.program("print(sorted(os.environ), os.getcwd(), os.environ['HOME'], repr(sys.stdin.read()), os.listdir())")
        with mock.patch.dict(os.environ, {"GITHUB_RUN_ID": "1", "GITHUB_ENV": "/x"}):
            output = run(["demo"], self.programs, self.root, 30)["output"]
        names = ["COLUMNS", "HOME", "LANG", "NO_COLOR", "PATH", "TERM", "TMPDIR"]
        self.assertEqual(output.replace("'LC_CTYPE', ", ""), f"{names} . ~ '' []")

    def test_a_server_is_stopped_with_an_interrupt(self):
        self.program(
            'print("listening", flush=True)\ntry:\n    time.sleep(60)\n'
            'except KeyboardInterrupt:\n    print("bye", flush=True); sys.exit(0)'
        )
        result = run(["demo"], self.programs, self.root, 1)
        self.assertEqual(result["output"], "listening\nbye")
        self.assertEqual(result["ended"], "still running after 1 seconds, stopped with Ctrl+C, exit code 0")

    def test_a_program_that_ignores_the_interrupt_is_killed(self):
        self.program('signal.signal(signal.SIGINT, signal.SIG_IGN); print("stuck", flush=True); time.sleep(60)')
        result = run(["demo"], self.programs, self.root, 1)
        self.assertEqual(result["output"], "stuck")
        self.assertTrue(result["ended"].endswith("ignored Ctrl+C, ended by SIGKILL"), result["ended"])

    def test_what_a_program_leaves_running_ends_with_it(self):
        child = "import signal, time; signal.signal(signal.SIGINT, signal.SIG_IGN); print('up', flush=True); time.sleep(60)"
        for body in ("", "time.sleep(60)"):
            with self.subTest(body=body), tempfile.TemporaryDirectory() as folder:
                self.program(
                    "import subprocess\n"
                    f"child = subprocess.Popen([sys.executable, '-c', {child!r}], stdout=subprocess.PIPE)\n"
                    f"child.stdout.readline(); print(child.pid, flush=True)\n{body}"
                )
                pid = int(run(["demo"], self.programs, Path(folder), 2)["output"].splitlines()[0])
                for _ in range(100):
                    try:
                        state = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8").rpartition(")")[2].split()[0]
                    except (FileNotFoundError, ProcessLookupError):  # Also when it ends during the read.
                        break
                    if state == "Z":  # Ended, and only waits for init to collect it.
                        break
                    time.sleep(0.05)
                else:
                    self.fail(f"process {pid} is still running")

    def test_a_program_that_was_not_built_is_an_error(self):
        with self.assertRaisesRegex(CaptureError, "no program named demo"):
            run(["demo"], {}, self.root, 1)

    def test_every_command_starts_with_empty_folders(self):
        self.program(
            "import tempfile\nfolders = ['.', os.environ['HOME'], tempfile.gettempdir()]\n"
            "print(*(os.listdir(folder) for folder in folders), folders[2])\n"
            "for folder in folders: open(f'{folder}/demo.pid', 'w').close()"
        )
        commits = {"before": SHA, "after": "b" * 40}
        with mock.patch.object(capture, "build", return_value=self.programs):
            runs = capture.capture(self.root, commits, [["demo"], ["demo"]], [], 30)
        self.assertEqual({entry["output"] for entries in runs.values() for entry in entries}, {"[] [] [] $TMPDIR"})
        self.assertEqual([len(entries) for entries in runs.values()], [2, 2])


class ProgramTests(unittest.TestCase):
    """Choose the programs among everything that cargo reports."""

    @staticmethod
    def artifact(executable, kind="bin", *, test=False, package="path+file:///s#demo@1.0.0"):
        """Return the message of one artifact."""
        return json.dumps({
            "reason": "compiler-artifact", "package_id": package, "target": {"kind": [kind], "name": "demo"}, "profile": {"test": test},
            "executable": executable,
        })

    def test_only_binaries_count_in_any_order(self):
        binary = self.artifact("/t/debug/demo")
        for other in (
            self.artifact("/t/debug/examples/demo", "example"), self.artifact("/t/debug/deps/demo", "test", test=True),
            self.artifact("/t/debug/deps/demo", "bench"), self.artifact("/t/debug/deps/demo", test=True),
            self.artifact(None, "lib"), '{"reason": "build-finished", "success": true}', binary,
        ):
            for messages in ([binary, other], [other, binary]):
                with self.subTest(messages=messages):
                    self.assertEqual(capture.built_programs("\n".join(messages)), {"demo": Path("/t/debug/demo")})

    def test_two_binaries_with_one_name_are_an_error(self):
        binary = self.artifact("/t/debug/demo")
        for other in (self.artifact("/t/x86_64/debug/demo"), self.artifact("/t/debug/demo", package="path+file:///s/b#1.0.0")):
            for messages in ([binary, other], [other, binary]):
                with self.subTest(messages=messages), self.assertRaisesRegex(CaptureError, "more than one program named demo"):
                    capture.built_programs("\n".join(messages))


@unittest.skipUnless(shutil.which("cargo"), "needs cargo")
class CaptureTests(unittest.TestCase):
    """Build and run two commits of a small crate."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name).resolve()
        self.source = self.root / "source"
        self.extra = ("", "")
        (self.source / "src/bin").mkdir(parents=True)
        self.git("init", "-q")
        (self.source / "src/bin/demo.rs").write_text(
            'fn main() { println!("demo {}", env!("CARGO_PKG_VERSION")); }\n', encoding="utf-8")
        self.commits = [self.release(version) for version in ("1.0.0", "1.1.0")]

    def git(self, *arguments):
        """Run git in the checkout."""
        command = ["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", *arguments]
        result = subprocess.run(  # nosec B603  # nosemgrep: dangerous-subprocess-use-audit
            command, cwd=self.source, check=True, capture_output=True, text=True,
        )
        return result.stdout.strip()

    def release(self, version):
        """Commit a version and return the commit."""
        (self.source / "Cargo.toml").write_text(
            f'[package]\nname = "demo"\nversion = "{version}"\nedition = "2021"\n\n[workspace]\n{self.extra[0]}', encoding="utf-8")
        (self.source / "Cargo.lock").write_text(
            f'version = 4\n\n[[package]]\nname = "demo"\nversion = "{version}"\n{self.extra[1]}', encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "-qm", version)
        return self.git("rev-parse", "HEAD")

    def capture(self, *extra):
        """Run the script and return its status, log and recorded output."""
        output, log = self.root / "out.json", io.StringIO()
        arguments = ["--source", str(self.source), "--base", self.commits[0], "--head", self.commits[1],
                     "--output", str(output), *extra]
        with mock.patch.object(sys, "argv", ["capture", *arguments]), redirect_stdout(log):
            status = capture.main()
        return status, log.getvalue(), json.loads(output.read_text()) if output.exists() else None

    def test_both_commits_are_built_and_run(self):
        status, log, runs = self.capture("--commands", "demo --version", "--build=--bin demo")
        self.assertEqual(status, 0, log)
        self.assertEqual({side: [entry["output"] for entry in entries] for side, entries in runs.items()},
                         {"before": ["demo 1.0.0"], "after": ["demo 1.1.0"]})

    def test_an_example_with_the_same_name_is_not_shown(self):
        (self.source / "examples").mkdir()
        (self.source / "examples/demo.rs").write_text('fn main() { println!("tutorial"); }\n', encoding="utf-8")
        self.commits = [self.release(version) for version in ("1.2.0", "1.3.0")]
        status, log, runs = self.capture("--commands", "demo --version", "--build=--all-targets")
        self.assertEqual(status, 0, log)
        self.assertEqual([runs[side][0]["output"] for side in ("before", "after")], ["demo 1.2.0", "demo 1.3.0"])

    def test_a_build_script_leaves_nothing_for_the_other_commit(self):
        (self.source / ".gitignore").write_text("VERSION\n", encoding="utf-8")
        (self.source / "build.rs").write_text("""use std::{env, fs, path::PathBuf};

fn main() {
    let folder = |name| PathBuf::from(env::var(name).unwrap());
    let folders = [PathBuf::new(), folder("CARGO_TARGET_DIR"), folder("HOME"), env::temp_dir()];
    let kept = folders.map(|folder| {
        let file = folder.join("VERSION");
        if !file.exists() {
            fs::write(&file, env!("CARGO_PKG_VERSION")).unwrap();
        }
        fs::read_to_string(file).unwrap()
    });
    println!("cargo:rustc-env=KEPT={}", kept.join(" "));
}
""", encoding="utf-8")
        (self.source / "src/bin/demo.rs").write_text("""fn main() {
    println!("{} {}", env!("CARGO_MANIFEST_DIR"), env!("KEPT"));
}
""", encoding="utf-8")
        self.commits = [self.release(version) for version in ("1.2.0", "1.3.0")]
        # One that someone left in the given checkout does not count either.
        (self.source / "VERSION").write_text("0.1.0", encoding="utf-8")
        status, log, runs = self.capture("--commands", "demo --version")
        self.assertEqual(status, 0, log)
        before, after = (runs[side][0]["output"].split() for side in ("before", "after"))
        self.assertEqual([before[1:], after[1:]], [["1.2.0"] * 4, ["1.3.0"] * 4])
        self.assertEqual(before[0], after[0])
        self.assertEqual((self.source / "VERSION").read_text(encoding="utf-8"), "0.1.0")

    def test_a_build_folder_of_the_repository_is_not_shared(self):
        # Nothing in this package changes, so cargo would take it from there.
        (self.source / "info/src").mkdir(parents=True)
        (self.source / "info/Cargo.toml").write_text(
            '[package]\nname = "info"\nversion = "0.1.0"\nedition = "2021"\n', encoding="utf-8")
        (self.source / "info/src/lib.rs").write_text(
            'pub const COMMIT: &str = env!("COMMIT");\n', encoding="utf-8")
        (self.source / "info/build.rs").write_text("""fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-env=COMMIT={}", std::env::var("GITHUB_SHA").unwrap());
}
""", encoding="utf-8")
        (self.source / "src/bin/demo.rs").write_text('fn main() { println!("{}", info::COMMIT); }\n', encoding="utf-8")
        self.extra = ('[dependencies]\ninfo = { path = "info" }\n',
                      'dependencies = ["info"]\n\n[[package]]\nname = "info"\nversion = "0.1.0"\n')
        self.commits = [self.release(version) for version in ("1.2.0", "1.3.0")]
        shared = f'"{self.root}/shared"'
        for build in (f"--config 'build.build-dir={shared}'", f"--config 'build.target-dir={shared}'"):
            with self.subTest(build=build):
                status, log, runs = self.capture("--commands", "demo", f"--build={build}")
                self.assertEqual(status, 0, log)
                self.assertEqual([runs[side][0]["output"] for side in ("before", "after")], self.commits)
        (self.source / ".cargo").mkdir()
        (self.source / ".cargo/config.toml").write_text(f"[build]\nbuild-dir = {shared}\n", encoding="utf-8")
        self.commits = [self.release(version) for version in ("1.4.0", "1.5.0")]
        status, log, runs = self.capture("--commands", "demo")
        self.assertEqual(status, 0, log)
        self.assertEqual([runs[side][0]["output"] for side in ("before", "after")], self.commits)
        self.assertFalse((self.root / "shared").exists())
        (self.root / "out.json").unlink()
        self.assertEqual(self.capture("--commands", "demo", f"--build=--target-dir {shared}")[::2], (1, None))

    def test_a_program_shows_the_commit_it_is_built_from(self):
        (self.source / "src/bin/demo.rs").write_text("""fn main() {
    let others = (option_env!("GITHUB_REF_NAME"), option_env!("GITHUB_RUN_ID"), option_env!("HEAD"));
    println!("demo {} {} {:?}", env!("CARGO_PKG_VERSION"), env!("GITHUB_SHA"), others);
}
""", encoding="utf-8")
        self.commits = [self.release(version) for version in ("1.2.0", "1.3.0")]
        job = {"GITHUB_SHA": self.commits[0], "GITHUB_REF_NAME": "main", "GITHUB_RUN_ID": "1", "HEAD": self.commits[1]}
        with mock.patch.dict("os.environ", job):
            status, log, runs = self.capture("--commands", "demo --version")
        self.assertEqual(status, 0, log)
        shown = [runs[side][0]["output"] for side in ("before", "after")]
        self.assertEqual(shown, [f"demo {version} {commit} (None, None, None)"
                                 for version, commit in zip(("1.2.0", "1.3.0"), self.commits)])

    def test_a_failed_build_records_nothing(self):
        status, log, runs = self.capture("--commands", "demo", "--build=--bin other")
        self.assertEqual((status, runs), (1, None))
        self.assertIn("::error::Could not capture the release output: cargo failed", log)

    def test_a_program_that_the_release_removes_is_not_taken_from_the_earlier_build(self):
        (self.source / "src/bin/demo.rs").rename(self.source / "src/bin/renamed.rs")
        self.commits.append(self.release("1.2.0"))
        del self.commits[0]
        status, log, runs = self.capture("--commands", "demo --version")
        self.assertEqual((status, runs), (1, None))
        self.assertIn("the build made no program named demo", log)
        self.assertEqual(self.capture("--commands", "renamed")[0], 1)


if __name__ == "__main__":
    unittest.main()

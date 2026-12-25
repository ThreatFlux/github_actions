"""Run the dependency release gate against real, throwaway Git histories."""

import subprocess  # nosec B404
import tempfile
import unittest
from pathlib import Path

from dependency_release_gate import decide

MANIFEST = """[package]
name = "base"
version = "{version}"

[dependencies]
zip = "{zip}"

[dev-dependencies]
rstest = "{rstest}"
"""


class DependencyReleaseGateTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.git("init", "-q", "-b", "main")
        self.commit("feat: start")
        self.git("tag", "v0.4.2")

    def git(self, *arguments):
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"]
        subprocess.run(  # nosec B603 B607
            ["git", "-C", str(self.root), *identity, *arguments], check=True, capture_output=True
        )

    def commit(self, message, version="0.4.2", zip_version="9.9", rstest="0.26", lock="one"):
        (self.root / "Cargo.toml").write_text(MANIFEST.format(version=version, zip=zip_version, rstest=rstest))
        (self.root / "Cargo.lock").write_text(lock)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)

    def bump(self, requested="auto"):
        return decide(self.root, requested, "v")[0]

    def test_a_lockfile_only_update_does_not_release(self):
        self.commit("deps(deps): bump zip", lock="two")
        self.assertEqual(self.bump(), "auto")

    def test_a_changed_published_requirement_releases_a_patch(self):
        self.commit("chore(deps): bump zip", zip_version="9.10")
        self.assertEqual(self.bump(), "patch")

    def test_a_dev_requirement_does_not_release(self):
        self.commit("chore(deps): bump rstest", rstest="0.27")
        self.assertEqual(self.bump(), "auto")

    def test_the_release_tool_keeps_a_bump_it_can_infer(self):
        for message in ("feat(api): add", "fix: repair", "refactor(api)!: rename", "docs: x\n\nBREAKING CHANGE: gone"):
            with self.subTest(message=message):
                self.git("reset", "-q", "--hard", "v0.4.2")
                self.commit(message)
                self.commit("chore(deps): bump zip", zip_version="9.10")
                self.assertEqual(self.bump(), "auto")

    def test_a_pending_version_is_left_to_the_tag_phase(self):
        self.commit("chore(release): v0.4.3", version="0.4.3", zip_version="9.10")
        self.assertEqual(self.bump(), "auto")

    def test_a_version_someone_chose_in_the_open_proposal_is_kept(self):
        self.commit("chore(deps): bump zip", zip_version="9.10")
        for version, level in (
            ("0.4.3", "patch"), ("0.5.0", "minor"), ("1.0.0", "major"),
            ("0.4.1", "patch"), ("0.4.5", "auto"), ("0.7.0", "auto"), ("3.0.0", "auto"),
        ):
            with self.subTest(version=version):
                manifest = MANIFEST.format(version=version, zip="9.9", rstest="0.26")
                self.assertEqual(decide(self.root, "auto", "v", manifest)[0], level)

    def test_text_inside_an_update_message_is_not_a_fix(self):
        self.commit("chore(deps): bump zip\n\nfix: from its changelog\nfeat(api)!: also from it", zip_version="9.10")
        self.assertEqual(self.bump(), "patch")

    def test_a_merge_counts_only_when_its_title_is_breaking(self):
        for title, expected in (("feat: add", "patch"), ("feat(api)!: rename", "auto")):
            with self.subTest(title=title):
                self.git("reset", "-q", "--hard", "v0.4.2")
                self.git("checkout", "-q", "-B", "work")
                self.commit("chore(deps): bump zip", zip_version="9.10")
                self.git("checkout", "-q", "main")
                self.git("merge", "-q", "--no-ff", "work", "-m", f"Merge pull request #1 from o/work\n\n{title}")
                self.assertEqual(self.bump(), expected)

    def test_an_explicit_request_always_wins(self):
        self.commit("chore(deps): bump zip", zip_version="9.10")
        self.assertEqual(self.bump("major"), "major")

    def test_a_repository_without_a_release_is_left_alone(self):
        self.git("tag", "-d", "v0.4.2")
        self.assertEqual(self.bump(), "auto")

    def test_workspace_requirements_reach_the_published_member(self):
        def write(version, thiserror, sibling):
            (self.root / "Cargo.toml").write_text(
                f'[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nversion = "{version}"\n'
                f'[workspace.dependencies]\nthiserror = "{thiserror}"\nother = "{sibling}"\n'
            )
            for name, publish in (("one", "true"), ("other", "false")):
                (self.root / "crates" / name).mkdir(parents=True, exist_ok=True)
                body = "other.workspace = true\nthiserror.workspace = true\n" if name == "one" else ""
                (self.root / "crates" / name / "Cargo.toml").write_text(
                    f'[package]\nname = "{name}"\nversion.workspace = true\npublish = {publish}\n[dependencies]\n{body}'
                )
            self.git("add", "-A")
            self.git("commit", "-q", "-m", "chore: x")

        write("1.0.0", "2.0.21", "1.0.0")
        self.git("tag", "v1.0.0")
        write("1.0.0", "2.0.21", "1.0.1")
        self.assertEqual(self.bump(), "auto", "a sibling's version is not a new requirement")
        write("1.0.0", "2.0.24", "1.0.1")
        self.assertEqual(self.bump(), "patch")


if __name__ == "__main__":
    unittest.main()

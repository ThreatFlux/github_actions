"""Run the dependency release gate against real, throwaway Git histories."""

import os
import shlex
import subprocess  # nosec B404
import tempfile
import unittest
from pathlib import Path

from dependency_release_gate import decide
from test_reusable_release_gate import WORKFLOW, run_gate_script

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
        identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false"]
        subprocess.run(  # nosec B603 B607
            ["git", "-C", str(self.root), *identity, *arguments], check=True, capture_output=True
        )

    def commit(self, message, version="0.4.2", zip_version="9.9", rstest="0.26", lock="one"):
        (self.root / "Cargo.toml").write_text(MANIFEST.format(version=version, zip=zip_version, rstest=rstest))
        (self.root / "Cargo.lock").write_text(lock)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", message)

    def bump(self):
        return decide(self.root, "v")[0]

    def test_a_lockfile_only_update_does_not_release(self):
        self.commit("deps(deps): bump zip", lock="two")
        self.assertEqual(self.bump(), "")

    def test_a_changed_published_requirement_releases_a_patch(self):
        self.commit("chore(deps): bump zip", zip_version="9.10")
        self.assertEqual(self.bump(), "patch")

    def test_a_tag_the_release_tool_does_not_take_for_a_version_is_ignored(self):
        for tag in [
            "v18446744073709551616.0.0",  # beyond an unsigned 64-bit integer
            "v9.0.0\u00a0old",  # a nonbreaking space is part of the name
            "v09.0.0",
            "v\u0669.0.0",  # a digit, but not an ASCII one
        ]:
            self.git("tag", tag)
        self.commit("deps(deps): bump zip", zip_version="9.10")
        self.assertEqual(self.bump(), "patch")
        self.git("tag", "v18446744073709551615.0.0", "HEAD~1")
        self.assertEqual(self.bump(), "")

    def test_a_dev_requirement_does_not_release(self):
        self.commit("chore(deps): bump rstest", rstest="0.27")
        self.assertEqual(self.bump(), "")

    def test_a_pending_version_is_left_to_the_tag_phase(self):
        self.commit("chore(release): v0.4.3", version="0.4.3", zip_version="9.10")
        self.assertEqual(self.bump(), "")

    def test_a_repository_without_a_release_is_left_alone(self):
        self.git("tag", "-d", "v0.4.2")
        self.assertEqual(self.bump(), "")

    def test_workspace_requirements_reach_the_published_member(self):
        def write(version, thiserror, sibling, features="old", folder="other"):
            (self.root / "Cargo.toml").write_text(
                f'[workspace]\nmembers = ["crates/*"]\n[workspace.package]\nversion = "{version}"\n'
                f'[workspace.dependencies]\nthiserror = "{thiserror}"\n'
                f'other = {{ version = "{sibling}", path = "crates/{folder}", features = ["{features}"] }}\n'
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
        self.assertEqual(self.bump(), "", "a sibling's version is not a new requirement")
        write("1.0.0", "2.0.21", "1.0.1", folder="moved")
        self.assertEqual(self.bump(), "", "a path is not published")
        write("1.0.0", "2.0.21", "1.0.1", features="new")
        self.assertEqual(self.bump(), "patch", "a sibling's features are published")
        write("1.0.0", "2.0.24", "1.0.1")
        self.assertEqual(self.bump(), "patch")

    def write_manifests(self, files, message="chore(deps): bump"):
        for folder, text in files.items():
            (self.root / folder).mkdir(parents=True, exist_ok=True)
            (self.root / folder / "Cargo.toml").write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def test_a_path_dependency_inside_the_workspace_is_a_member(self):
        def files(serde, workspace="", root="helper = { path = 'helper', version = '0.4.3' }", helper="0.4.3"):
            leaf = f"[package]\nname = 'leaf'\nversion = '0.4.3'\n[dependencies]\nserde = '{serde}'\n"
            return {
                ".": f"[package]\nname = 'root'\nversion = '0.4.3'\n[workspace]\n{workspace}\n[dependencies]\n{root}\n",
                # Reached through another member, from a build script, by a relative path.
                "helper": f"[package]\nname = 'helper'\nversion = '{helper}'\n[target.'cfg(unix)'.build-dependencies]\n"
                          "leaf = { path = '../leaf', version = '0.4.3' }\n",
                "leaf": leaf,
                "stray": leaf.replace("leaf", "stray"),
            }

        inherited = "[workspace.dependencies]\nhelper = { path = 'helper', version = '0.4.3' }"
        cases = (
            ("", {}, "patch"),
            (inherited, {"root": "helper.workspace = true"}, "patch"),
            ("exclude = ['leaf']", {}, ""),
            ("exclude = ['helper']", {}, ""),
            ("exclude = ['helper']\nmembers = ['helper']", {}, "patch"),
            ("", {"root": ""}, ""),
        )
        for number, (workspace, options, expected) in enumerate(cases):
            with self.subTest(workspace=workspace, options=options):
                self.git("checkout", "-q", "-B", "main", "v0.4.2")
                self.write_manifests(files("1.0.200", workspace, **options))
                self.git("tag", "-f", "v0.4.3")
                self.assertEqual(self.bump(), "")
                self.write_manifests(files("1.0.201", workspace, **options))
                self.assertEqual(self.bump(), expected, number)

    def test_a_sibling_version_counts_where_the_release_tool_does_not_move_it(self):
        def files(requirement, inherited, member, exclude=""):
            shared = f"[workspace.dependencies]\ntwo = {{ path = 'two', version = '{requirement}' }}" if inherited else ""
            two = "two.workspace = true" if inherited else f"two = {{ path = '../two', version = '{requirement}' }}"
            package = "[package]\nname = '{0}'\nversion = '0.4.2'\n[dependencies]\n{1}\n"
            return {
                ".": f"[workspace]\nmembers = ['one', 'two'{member}]\n{exclude}\n[workspace.package]\nversion = '0.4.2'\n{shared}\n",
                "one": package.format("one", "helper = { path = '../helper', version = '0.4.2' }"),
                "helper": package.format("helper", two),
                "two": package.format("two", ""),
            }

        # Cargo keeps a member that is also excluded, but the release tool leaves it alone.
        excluded = (False, ", 'helper'", "exclude = ['helper']")
        for case, expected in (((False, ""), "patch"), ((False, ", 'helper'"), ""), ((True, ""), ""), (excluded, "patch")):
            with self.subTest(case=case):
                self.write_manifests(files("=0.4.2", *case))
                self.git("tag", "-f", "v0.4.2")
                self.write_manifests(files("^0.4.2", *case))
                self.assertEqual(self.bump(), expected)

    def test_a_folder_outside_ascii_is_read(self):
        def files(zip_version):
            return {".": "[workspace]\nmembers = ['crates/*']\n[workspace.package]\nversion = '1.0.0'\n",
                    "crates/café": MANIFEST.format(version="1.0.0", zip=zip_version, rstest="0.26")}

        self.write_manifests(files("9.9"))
        self.git("tag", "v1.0.0")
        self.write_manifests(files("9.10"))
        self.assertEqual(self.bump(), "patch")

    def test_a_renamed_sibling_keeps_its_version(self):
        def files(requirement):
            return {".": "[package]\nname = 'root'\nversion = '1.0.0'\n[workspace]\nmembers = ['helper']\n[dependencies]\n"
                         + requirement, "helper": "[package]\nname = 'helper'\nversion = '1.0.0'\n"}

        for number, (key, expected) in enumerate((("helper", ""), ("alias", "patch"))):
            with self.subTest(key=key):
                requirement = f"{key} = {{ package = 'helper', path = 'helper', version = '%s' }}"
                self.git("checkout", "-q", "-B", "main", "v0.4.2")
                self.write_manifests(files(requirement % "1.0.0"))
                self.git("tag", "-f", "v1.0.0")
                self.write_manifests(files(requirement % f"1.0.{number + 1}"))
                self.assertEqual(self.bump(), expected)

    def test_a_member_that_inherits_no_publishing_does_not_release(self):
        for number, (inherited, expected) in enumerate((("false", ""), ("[]", ""), ('["crates-io"]', "patch"), ("true", "patch"))):
            with self.subTest(publish=inherited):
                self.git("checkout", "-q", "-B", "main", "v0.4.2")
                (self.root / "one").mkdir(exist_ok=True)
                for zip_version in ("9.9", "9.10"):
                    text = MANIFEST.format(version="1.0.0", zip=zip_version, rstest="0.26")
                    (self.root / "one" / "Cargo.toml").write_text(text.replace("[dependencies]", "publish.workspace = true\n\n[dependencies]"))
                    (self.root / "Cargo.toml").write_text(
                        f'[workspace]\nmembers = ["one"]\n[workspace.package]\nversion = "1.0.{number}"\npublish = {inherited}\n')
                    self.git("add", "-A")
                    self.git("commit", "-q", "-m", "chore(deps): bump zip")
                    if zip_version == "9.9":
                        self.git("tag", f"v1.0.{number}")
                self.assertEqual(self.bump(), expected)

    def test_only_workspace_members_can_ask_for_a_release(self):
        def write(folder, zip_version):
            (self.root / folder).mkdir(parents=True, exist_ok=True)
            text = MANIFEST.format(version="1.0.0", zip=zip_version, rstest="0.26")
            (self.root / folder / "Cargo.toml").write_text(text.replace('"base"', f'"{folder.replace("/", "-")}"'))
            self.git("add", "-A")
            self.git("commit", "-q", "-m", "chore(deps): bump zip")

        folders = {"crates/one": "patch", "deep/a/b": "patch", "crates/fixture": "", "crates/one/fixtures/two": "", "other": ""}
        (self.root / "Cargo.toml").write_text(
            '[workspace]\nmembers = ["crates/*", "deep/**"]\nexclude = ["crates/fixture"]\n[workspace.package]\nversion = "1.0.0"\n')
        for folder in folders:
            write(folder, "9.9")
        self.git("tag", "v1.0.0")
        for folder, expected in folders.items():
            with self.subTest(folder=folder):
                self.git("reset", "-q", "--hard", "v1.0.0")
                write(folder, "9.10")
                self.assertEqual(self.bump(), expected)

    def test_the_workflow_step_takes_any_tag_prefix(self):
        step = WORKFLOW.read_text(encoding="utf-8").split("      - name: Check for changed published requirements\n", 1)[1]
        command = step.split("        run: ", 1)[1].split("\n", 1)[0]
        (self.root / ".release-action").mkdir()
        (self.root / ".release-action/scripts").symlink_to(Path(__file__).resolve().parent)
        # Git's own command refuses a tag name that starts with "-", but GitHub's API does not have to.
        for prefix in ["-v", "--list"]:
            self.git("update-ref", f"refs/tags/{prefix}0.4.2", "HEAD")
        self.git("tag", "sdk-v0.4.2")
        self.commit("chore(deps): bump zip", zip_version="9.10")
        output = self.root / "output"
        # A blank prefix means the default, as in the release tool.
        for prefix in ["v", "sdk-v", "-v", "--list", "", " "]:
            with self.subTest(prefix=prefix):
                output.write_text("", encoding="utf-8")
                result = run_gate_script(
                    f"cd {shlex.quote(str(self.root))}\n{command}\n",
                    {**os.environ, "TAG_PREFIX": prefix, "GITHUB_OUTPUT": str(output)},
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(output.read_text(encoding="utf-8"), "minimum-bump=patch\n")


if __name__ == "__main__":
    unittest.main()

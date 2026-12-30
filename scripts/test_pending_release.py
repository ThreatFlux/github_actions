"""Check which manifest versions count as merged but not tagged."""

import importlib.util
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("pending_release", Path(__file__).with_name("pending_release.py"))
PENDING = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PENDING)


class PendingReleaseTests(unittest.TestCase):
    def test_a_version_ahead_of_every_stable_tag_is_pending(self):
        for version, tags in [
            ("0.7.5", {"v0.7.4"}),
            ("0.10.0", {"v0.9.0"}),
            ("0.1.0", set()),
            ("1.0.0", {"v1.0.0-beta.1", "v0.9.0"}),
            ("0.7.5", {"v0.7.4", "v0", "v0.7", "v0.9.0-rc.1", "vnext"}),
        ]:
            with self.subTest(version=version, tags=tags):
                self.assertEqual(PENDING.pending(version, tags, "v"), version)

    def test_a_tagged_older_or_unreadable_version_is_not(self):
        for version, tags in [
            ("0.7.4", {"v0.7.4"}),
            ("0.7.4", {"v0.8.0"}),
            ("0.8.0-beta.1", {"v0.7.0", "v0.8.0-beta.1"}),
            ("0.8.0-beta.1", {"v0.8.0"}),
            ("next", {"v0.7.4"}),
            (None, set()),
        ]:
            with self.subTest(version=version, tags=tags):
                self.assertEqual(PENDING.pending(version, tags, "v"), "")

    def test_the_prefix_separates_two_release_lines(self):
        self.assertEqual(PENDING.pending("0.2.0", {"cli-v0.1.0"}, "cli-v"), "0.2.0")
        self.assertEqual(PENDING.pending("0.2.0", {"cli-v0.2.0"}, "cli-v"), "")

    def test_the_manifest_is_read_as_the_release_tool_reads_it(self):
        for text, expected in [
            ('[package]\nname = "a"\nversion = "1.2.3"\n', "1.2.3"),
            ('[package]\nname = "a"\nversion.workspace = true\n[workspace.package]\nversion = "1.2.3"\n', "1.2.3"),
            ('[workspace]\nmembers = []\n[workspace.package]\nversion = "1.2.3"\n', "1.2.3"),
            ('[workspace]\nmembers = []\n', None),
            ("not toml", None),
            (None, None),
        ]:
            with self.subTest(text=text), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                if text is not None:
                    (root / "Cargo.toml").write_text(text, encoding="utf-8")
                self.assertEqual(PENDING.manifest_version(root), expected)


if __name__ == "__main__":
    unittest.main()

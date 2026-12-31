"""Check which manifest versions count as merged but not tagged."""

import contextlib
import importlib.util
import io
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

SPEC = importlib.util.spec_from_file_location("pending_release", Path(__file__).with_name("pending_release.py"))
PENDING = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PENDING)


class PendingReleaseTests(unittest.TestCase):
    def test_the_shared_cases_match_the_release_tool(self):
        # src/release_advanced_base_tests.rs runs the same file through the tool.
        cases = tomllib.loads(Path(__file__).with_name("pending_release_cases.toml").read_text(encoding="utf-8"))
        for case in cases["case"]:
            with self.subTest(case=case):
                expected = case["version"] if case["pending"] else ""
                self.assertEqual(PENDING.pending(case["version"], set(case["tags"]), case["prefix"]), expected)

    def test_a_missing_or_unreadable_version_is_not_pending(self):
        for version in ["next", None]:
            with self.subTest(version=version):
                self.assertEqual(PENDING.pending(version, {"v0.7.4"}, "v"), "")

    def test_versions_sort_as_in_the_release_tool(self):
        ordered = [
            "0.9.0", "1.0.0-0", "1.0.0-1", "1.0.0-alpha", "1.0.0-alpha.1", "1.0.0-alpha.beta", "1.0.0-beta.2",
            "1.0.0-beta.11", "1.0.0-rc.1", "1.0.0", "1.0.0+0", "1.0.0+00", "1.0.0+1", "1.0.0+a", "1.0.0+a.1", "1.0.1",
        ]
        keys = [PENDING.precedence(version) for version in ordered]
        self.assertEqual(sorted(reversed(keys)), keys)
        self.assertEqual(len(set(keys)), len(keys))
        for invalid in ["1.0", "01.0.0", "1.0.0-01", "1.0.0-", "1.0.0+", "1.0.0-a..b", "v1.0.0", f"1.0.{2**64}"]:
            with self.subTest(version=invalid):
                self.assertIsNone(PENDING.precedence(invalid))

    def test_every_prefix_git_allows_reaches_the_tag_query_encoded(self):
        with mock.patch.object(PENDING.subprocess, "run") as run:
            run.return_value = mock.Mock(returncode=0, stdout="refs/tags/release+v0.7.4\n")
            tags = PENDING.release_tags("acme/demo", "release+v")
        self.assertEqual(run.call_args.args[0][3], "repos/acme/demo/git/matching-refs/tags/release%2Bv")
        self.assertEqual(PENDING.pending("0.7.5", tags, "release+v"), "0.7.5")

    def test_a_tag_name_with_unicode_white_space_stays_one_name(self):
        with mock.patch.object(PENDING.subprocess, "run") as run:
            run.return_value = mock.Mock(returncode=0, stdout="refs/tags/v0.7.4\nrefs/tags/v0.9.0\u00a0old\n")
            self.assertEqual(PENDING.release_tags("acme/demo", "v"), {"v0.7.4", "v0.9.0\u00a0old"})

    def test_a_blank_prefix_means_the_default_as_in_the_release_tool(self):
        for prefix, expected in [("", "v"), (" ", "v"), ("v", "v"), ("sdk-v", "sdk-v")]:
            with self.subTest(prefix=prefix), tempfile.TemporaryDirectory() as directory:
                (Path(directory) / "Cargo.toml").write_text('[package]\nversion = "0.7.5"\n', encoding="utf-8")
                arguments = ["", "--repo", directory, "--repository", "acme/demo", "--tag-prefix", prefix]
                # GitHub lists only the tags that start with the prefix asked for.
                tags = {name for name in ("v0.7.4", "sdk-v0.7.4", "1.0.0") if name.startswith(expected)}
                with (
                    mock.patch.object(PENDING.sys, "argv", arguments),
                    mock.patch.object(PENDING, "release_tags", return_value=tags) as listed,
                    contextlib.redirect_stdout(io.StringIO()) as output,
                ):
                    self.assertEqual(PENDING.main(), 0)
                listed.assert_called_once_with("acme/demo", expected)
                self.assertEqual(output.getvalue(), "0.7.5\n")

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

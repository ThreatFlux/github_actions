"""Exercise the vendored crate check with a faked registry and a fake GitHub API."""

import contextlib
import hashlib
import io
import os
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import vendored_crates as vendored

ENTRY = """schema = 1

[[crate]]
name = "oauth2"
version = "5.0.0"
path = "src/oauth"
reason = "5.x needs chrono"
drop-when = [{conditions}]
"""
NO_CHRONO = '{ dependency = "chrono", absent = true }'


def need(name, req, *, optional=False, kind="normal", package=None):
    return {"name": name, "req": req, "optional": optional, "kind": kind, "package": package}


def release(name, version, *deps, yanked=False, cksum=""):
    return {"name": name, "vers": version, "deps": list(deps), "yanked": yanked, "cksum": cksum}


def archive_of(name, version, files):
    """Build the .crate file of a release."""
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:gz") as archive:
        for path, text in files.items():
            member = tarfile.TarInfo(f"{name}-{version}/{path}")
            member.size = len(text.encode())
            archive.addfile(member, io.BytesIO(text.encode()))
    return raw.getvalue()


class RequirementTests(unittest.TestCase):
    def test_matches_cargo(self):
        for requirement, inside, outside in (
            ("^48.0.10", [(48, 0, 10), (48, 9, 0)], [(48, 0, 9), (49, 0, 0)]),
            ("0.9.1", [(0, 9, 1), (0, 9, 9)], [(0, 10, 0), (1, 0, 0)]),
            ("^0.0.3", [(0, 0, 3)], [(0, 0, 4)]),
            ("0", [(0, 0, 0), (0, 9, 0)], [(1, 0, 0)]),
            ("~1.2.3", [(1, 2, 9)], [(1, 3, 0), (1, 2, 2)]),
            ("~1", [(1, 9, 0)], [(2, 0, 0)]),
            ("=3.17.1", [(3, 17, 1)], [(3, 17, 2)]),
            ("1.2.*", [(1, 2, 0), (1, 2, 7)], [(1, 3, 0)]),
            ("1.2.x", [(1, 2, 0), (1, 2, 7)], [(1, 3, 0)]),
            ("1.X.*", [(1, 2, 0), (1, 9, 7)], [(2, 0, 0)]),
            (">1.2", [(1, 3, 0)], [(1, 2, 5)]),
            ("<=1.2", [(1, 2, 5), (1, 0, 0)], [(1, 3, 0)]),
            (">=48.0.12, <49", [(48, 0, 12)], [(48, 0, 11), (49, 0, 0)]),
            ("^6.0.0-alpha.1", [(6, 0, 0)], [(5, 1, 0)]),
            # A prerelease comes before its release, and an exact pin on one takes nothing else.
            ("=1.2.3", [(1, 2, 3)], [(1, 2, 2), (1, 2, 4)]),
            ("=1.2.3-rc.1", [], [(1, 2, 2), (1, 2, 3), (1, 2, 4)]),
            (">1.2.3-rc.1", [(1, 2, 3), (1, 2, 4)], [(1, 2, 2)]),
            (">1.2.3", [(1, 2, 4)], [(1, 2, 3)]),
            ("=1.2.3+build.01", [(1, 2, 3)], [(1, 2, 4)]),
            ("^1.2.3-0.01a.x-y", [(1, 2, 3)], [(1, 2, 2)]),
            (">=1.2.3-rc.1", [(1, 2, 3)], [(1, 2, 2)]),
            ("<1.2.3-rc.1", [(1, 2, 2)], [(1, 2, 3)]),
            ("<=1.2.3-rc.1", [(1, 2, 2)], [(1, 2, 3)]),
            ("~1.2.3-rc.1", [(1, 2, 3), (1, 2, 9)], [(1, 2, 2), (1, 3, 0)]),
            ("*", [(0, 0, 1), (9, 0, 0)], []),
        ):
            for version in inside:
                self.assertTrue(vendored.satisfies(requirement, version), f"{requirement} {version}")
            for version in outside:
                self.assertFalse(vendored.satisfies(requirement, version), f"{requirement} {version}")

    def test_refuses_what_it_cannot_read(self):
        for requirement in ("", "latest", "1.2.3.4", ">=1 <2", ">=2, latest", "1.2-rc.1", "1.*.0", "1.x.2", "1.*-rc.1", "01.2",
                            "1.2.3-01", "1.2.3-rc..1", "1.2.3-", "1.2.3+build.", "1.2.3+"):
            with self.assertRaises(vendored.ChainError):
                vendored.satisfies(requirement, (1, 0, 0))


class CheckTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        (self.root / ".github").mkdir()
        (self.root / "src/oauth").mkdir(parents=True)
        self.index = {
            "oauth2": [release("oauth2", "5.0.0", need("chrono", "^0.4")), release("oauth2", "5.1.0", need("chrono", "^0.4")),
                       release("oauth2", "6.0.0-alpha.1", need("jiff", "^1"))],
            "chrono": [release("chrono", "0.4.46")],
        }
        self.archives = {}

    def record(self, *conditions):
        (self.root / vendored.RECORD).write_text(ENTRY.replace("{conditions}", ", ".join(conditions)))

    def result(self, *conditions):
        self.record(*conditions)
        registry = vendored.Registry(lambda path: self.index[path.rsplit("/", 1)[1]], lambda path: self.archives[path])
        entry, = vendored.load_record(self.root)
        return vendored.compare(entry, registry)

    def test_a_newer_release_without_the_fix_or_a_prerelease_with_it_is_not_ready(self):
        result = self.result(NO_CHRONO)
        self.assertEqual((result.release, result.ready), ("5.1.0", False))
        self.assertIn("still needs chrono", result.findings[0].text)

    def test_the_stable_release_is_ready(self):
        self.index["oauth2"].append(release("oauth2", "6.0.0", need("jiff", "^1")))
        result = self.result(NO_CHRONO)
        self.assertEqual((result.release, result.ready), ("6.0.0", True))

    def test_a_yanked_release_does_not_count(self):
        self.index["oauth2"].append(release("oauth2", "6.0.0", yanked=True))
        self.assertFalse(self.result(NO_CHRONO).ready)

    def test_an_optional_development_or_renamed_dependency(self):
        for dependency, ready in (
            (need("chrono", "^0.4", optional=True), True),
            (need("chrono", "^0.4", kind="dev"), True),
            (need("clock", "^0.4", package="chrono"), False),
            (need("chrono", "^0.4", kind="build"), False),
        ):
            with self.subTest(dependency=dependency):
                self.index["oauth2"] = [release("oauth2", "6.0.0", dependency)]
                self.assertEqual(self.result(NO_CHRONO).ready, ready)

    def test_a_patched_dependency_release_is_enough(self):
        """The case of yara-x: upstream's own requirement already admits the patched Wasmtime."""
        self.index["oauth2"] = [release("oauth2", "5.0.0", need("wasmtime", "^48.0.10"))]
        self.index["wasmtime"] = [release("wasmtime", "48.0.11"), release("wasmtime", "50.0.5")]
        condition = '{ dependency = "wasmtime", allows = [">=48.0.12, <49", ">=50.0.5"] }'
        result = self.result(condition)
        self.assertFalse(result.ready)
        self.assertIn("allows 48.0.11, not >=48.0.12, <49 or >=50.0.5", result.findings[0].text)
        self.index["wasmtime"].append(release("wasmtime", "48.0.12"))
        self.assertTrue(self.result(condition).ready)

    def test_a_dependency_that_is_gone_needs_no_stable_release(self):
        condition = '{ dependency = "wasmtime", allows = [">=48.0.12"] }'
        self.index["wasmtime"] = [release("wasmtime", "49.0.0-rc.1")]
        self.assertTrue(self.result(condition).ready)
        self.index["oauth2"].append(release("oauth2", "6.0.0", need("wasmtime", "^48")))
        with self.assertRaisesRegex(vendored.ChainError, "no usable stable version of wasmtime"):
            self.result(condition)

    def test_a_companion_crate_has_to_follow(self):
        self.index["oauth2"].append(release("oauth2", "6.0.0"))
        self.index["oauth2-reqwest"] = [release("oauth2-reqwest", "0.1.0", need("oauth2", "^5"))]
        condition = '{ crate = "oauth2-reqwest", dependency = "oauth2", allows = [">=6"] }'
        self.assertFalse(self.result(NO_CHRONO, condition).ready)
        self.index["oauth2-reqwest"].append(release("oauth2-reqwest", "0.2.0", need("oauth2", "^6.0.0-alpha.1")))
        self.assertTrue(self.result(NO_CHRONO, condition).ready)

    def test_a_release_condition(self):
        self.assertFalse(self.result('{ release = ">=6" }').ready)
        self.assertTrue(self.result('{ release = "^5.1" }').ready)

    def test_a_fix_in_the_source(self):
        data = archive_of("oauth2", "5.1.0", {"src/lib.rs": "fn old() {}\nfn fixed() {}\n"})
        self.index["oauth2"][1]["cksum"] = hashlib.sha256(data).hexdigest()
        self.archives["/crates/oauth2/oauth2-5.1.0.crate"] = data
        for condition, ready in (('contains = "^fn fixed"', True), ('contains = "^fn other"', False),
                                 ('lacks = "fn old"', False), ('lacks = "fn other"', True)):
            with self.subTest(condition=condition):
                self.assertEqual(self.result(f'{{ file = "src/lib.rs", {condition} }}').ready, ready)
        # A file that upstream moved must not look like a removed defect.
        gone = self.result('{ file = "src/gone.rs", lacks = "fn old" }')
        self.assertFalse(gone.ready)
        self.assertIn("update the record", gone.findings[0].text)
        self.index["oauth2"][1]["cksum"] = "0" * 64
        with self.assertRaisesRegex(vendored.ChainError, "does not match"):
            self.result('{ file = "src/lib.rs", lacks = "fn old" }')

    def test_an_upstream_that_ends_before_the_copy_is_not_ready(self):
        self.index["oauth2"] = [release("oauth2", "4.9.0")]
        self.assertFalse(self.result(NO_CHRONO).ready)

    def test_an_empty_index_is_an_error(self):
        self.index["oauth2"] = [release("oauth2", "6.0.0-alpha.1")]
        with self.assertRaisesRegex(vendored.ChainError, "no usable stable version of oauth2"):
            self.result(NO_CHRONO)

    def test_a_mistyped_dependency_is_an_error(self):
        self.index["oauth2"].append(release("oauth2", "6.0.0", need("time", "^0.4", package="chrono")))
        for condition in ('absent = true', 'allows = [">=1"]'):
            self.assertFalse(self.result(f'{{ dependency = "chrono", {condition} }}').ready)
            with self.assertRaisesRegex(vendored.ChainError, "spells Chrono as chrono"):
                self.result(f'{{ dependency = "Chrono", {condition} }}')
            # The real index answers 404 here, which the client reports as an error.
            with self.assertRaises(KeyError):
                self.result(f'{{ dependency = "chorno", {condition} }}')

    def test_refuses_an_unclear_record(self):
        good = ENTRY.replace("{conditions}", NO_CHRONO)
        for text, message in (
            (good.replace("schema = 1", "schema = 2"), "schema = 1"),
            (good.replace(f"[{NO_CHRONO}]", "[]"), "drop-when"),
            (good.replace("src/oauth", "src/gone"), "remove the entry"),
            (good.replace("src/oauth", "../elsewhere"), "remove the entry"),
            *((good.replace("5.0.0", wrong), "stable version")
              for wrong in ("main", "5.0", "05.0.0", "5.0.0+build.", "5.0.0-rc.1", " 5.0.0")),
            (good.replace('reason = "5.x needs chrono"\n', ""), "needs exactly"),
            (good + good.partition("\n\n")[2], "twice"),
            (good.replace("absent = true", "absent = false"), "absent"),
            (good.replace("absent = true", "allows = []"), "allows"),
            (good.replace("absent = true", 'allows = ["newest"]'), "cannot read version requirement"),
            (good.replace(NO_CHRONO, '{ file = "a.rs", lacks = "(" }'), "regular expression"),
            (good.replace(NO_CHRONO, '{ dependency = "chrono" }'), "cannot read the condition"),
            (good.replace(NO_CHRONO, '{ note = "ask Bob" }'), "cannot read the condition"),
        ):
            with self.subTest(message=message, text=text):
                (self.root / vendored.RECORD).write_text(text)
                with self.assertRaisesRegex(vendored.ChainError, message):
                    vendored.load_record(self.root)
        (self.root / vendored.RECORD).write_text(good.replace("5.0.0", "5.0.0+build.01"))
        self.assertEqual(vendored.load_record(self.root)[0]["version"], "5.0.0+build.01")

    def test_names_replaced_crates_that_are_not_recorded(self):
        self.record(NO_CHRONO)
        (self.root / "Cargo.toml").write_text(
            '[dependencies]\nlocal = { path = "local" }\nforked = { git = "https://example.com/forked" }\n'
            '[build_dependencies]\nbuilder = { git = "https://example.com/builder" }\n'
            '[dev_dependencies]\ntester = { git = "https://example.com/tester" }\n'
            '[target."cfg(unix)".dependencies]\nshort = { package = "long-name", git = "https://example.com/long" }\n'
            '[target."cfg(unix)".build_dependencies]\nunix-builder = { git = "https://example.com/unix-builder" }\n'
            '[target."cfg(unix)".dev_dependencies]\nunix-tester = { git = "https://example.com/unix-tester" }\n'
            '[patch.crates-io]\noauth2 = { path = "src/oauth" }\nrmcp = { path = "vendor/rmcp" }\nserde = "1"\n'
            'mirrored = { version = "1", registry = "other" }\n')
        # The copy's own manifest and build output are not this repository's choice.
        (self.root / "src/oauth/Cargo.toml").write_text('[patch.crates-io]\ninner = { path = "." }\n')
        (self.root / "src/oauth/tests").mkdir()
        (self.root / "src/oauth/tests/Cargo.toml").write_text("[package")
        (self.root / "target").mkdir()
        (self.root / "target/Cargo.toml").write_text('[patch.crates-io]\nbuilt = { path = "." }\n')
        (self.root / ".cargo").mkdir()
        (self.root / ".cargo/config.toml").write_text('[patch.crates-io]\nconfigured = { path = "vendor/configured" }\n')
        self.assertEqual(self.unrecorded(), [
            "builder", "configured", "forked", "long-name", "mirrored", "rmcp", "tester", "unix-builder", "unix-tester"])

    def unrecorded(self):
        found = vendored.unrecorded(self.root, vendored.load_record(self.root))
        return [line.split()[0] for line in found]

    def test_an_older_table_name_counts_only_without_the_newer_one(self):
        self.record(NO_CHRONO)
        older = '{0}{1}_dependencies]\nignored = {{ git = "https://example.com/ignored" }}\n'.format
        newer = '{0}{1}-dependencies]\nactive = "1"\n'.format
        for scope in ("[", '[target."cfg(unix)".'):
            for kind in ("dev", "build"):
                (self.root / "Cargo.toml").write_text(older(scope, kind))
                self.assertEqual(self.unrecorded(), ["ignored"])
                (self.root / "Cargo.toml").write_text(older(scope, kind) + newer(scope, kind))
                self.assertEqual(self.unrecorded(), [])

    def test_reads_the_crate_name_in_a_replacement(self):
        index = "https://github.com/rust-lang/crates.io-index"
        for package in ("oauth2:5.0.0", "oauth2@5.0.0", f"{index}#oauth2:5.0.0", f"{index}#oauth2@5.0.0",
                        "https://example.com/oauth2#5.0.0", "https://example.com/oauth2?branch=main#5.0.0"):
            (self.root / "Cargo.toml").write_text(f'[replace]\n"{package}" = {{ path = "src/oauth" }}\n')
            self.record(NO_CHRONO)
            self.assertEqual(self.unrecorded(), [], package)
            (self.root / ".github/vendored-crates.toml").write_text("schema = 1\n")
            self.assertEqual(self.unrecorded(), ["oauth2"], package)

    def test_a_patch_that_leads_back_to_crates_io_is_not_a_copy(self):
        self.record(NO_CHRONO)
        for spec in ('"=1.0.19"', '{ version = "=1.0.19" }'):
            (self.root / "Cargo.toml").write_text(
                f'[dependencies]\nitoa = {{ registry = "alt", version = "1" }}\n[patch.alt]\nitoa = {spec}\n')
            self.assertEqual(self.unrecorded(), [])

    def test_follows_the_files_that_a_configuration_includes(self):
        self.record(NO_CHRONO)
        folder = self.root / ".cargo"
        folder.mkdir()
        (folder / "overrides.toml").write_text('include = "more/deep.toml"\n[patch.crates-io]\nitoa = { path = "dep" }\n')
        (folder / "more").mkdir()
        (folder / "more/deep.toml").write_text('[patch.crates-io]\nryu = { path = "dep" }\n')
        for include in ('"overrides.toml"', '["overrides.toml"]',
                        '[{ path = "overrides.toml" }, { path = "gone.toml", optional = true }]'):
            (folder / "config.toml").write_text(f"include = {include}\n")
            self.assertEqual(self.unrecorded(), ["itoa", "ryu"])
        for text in ('include = "gone.toml"', 'include = "config.toml"', 'include = "../../outside.toml"', 'paths = ["dep"]'):
            (folder / "config.toml").write_text(text)
            with self.assertRaises(vendored.ChainError):
                self.unrecorded()

    def test_merges_a_configuration_with_the_files_it_includes(self):
        self.record(NO_CHRONO)
        folder = self.root / ".cargo"
        folder.mkdir()
        (folder / "first.toml").write_text('[patch.crates-io]\nalias = { package = "wrong", path = "dep" }\n')
        (folder / "second.toml").write_text('[patch.crates-io]\nalias = { package = "itoa" }\n')
        (folder / "config.toml").write_text('include = ["first.toml", "second.toml"]\n')
        self.assertEqual(self.unrecorded(), ["itoa"])
        (folder / "config.toml").write_text(
            'include = ["first.toml", "second.toml"]\n[patch.crates-io]\nalias = { package = "ryu" }\n')
        self.assertEqual(self.unrecorded(), ["ryu"])

    def test_merges_a_configuration_with_those_of_the_folders_above(self):
        self.record(NO_CHRONO)
        patches = {
            ".cargo": 'alias = { package = "itoa" }\nryu = { path = "ryu" }',
            "app/.cargo": 'alias = { path = "dep" }',
            "app/inner/tool/.cargo": 'alias = { package = "memchr" }',
            "other/.cargo": 'bytes = { path = "bytes" }',
        }
        for folder, patch in patches.items():
            (self.root / folder).mkdir(parents=True)
            (self.root / folder / "config.toml").write_text(f"[patch.crates-io]\n{patch}\n")
        self.assertEqual(self.unrecorded(), ["bytes", "itoa", "memchr", "ryu"])
        entry = ENTRY.replace("{conditions}", NO_CHRONO).partition("\n\n")[2]
        with (self.root / vendored.RECORD).open("a") as record:
            record.write(entry.replace("oauth2", "itoa"))
        self.assertEqual(self.unrecorded(), ["bytes", "memchr", "ryu"])

    def test_reads_the_manifests_that_cargo_reads(self):
        self.record(NO_CHRONO)
        manifest = self.root / "Cargo.toml"
        manifest.write_text('\ufeff[patch.crates-io]\nitoa = { path = "dep" }\n', encoding="utf-8")
        self.assertEqual(self.unrecorded(), ["itoa"])
        # TOML 1.1 lets an inline table span lines. The workflow's Python reads it, and an older one has to say why not.
        manifest.write_text('[patch.crates-io]\nitoa = {\n path = "dep",\n}\n')
        if sys.version_info >= (3, 15):
            self.assertEqual(self.unrecorded(), ["itoa"])
        else:
            with self.assertRaisesRegex(vendored.ChainError, "needs Python 3.15"):
                self.unrecorded()

    def test_reads_the_configuration_that_cargo_uses(self):
        self.record(NO_CHRONO)
        active, ignored = self.root / ".cargo/config", self.root / ".cargo/config.toml"
        active.parent.mkdir()
        patch = '[patch.crates-io]\n{0} = {{ path = "{0}" }}\n'.format
        for files, expected in (({ignored: "other"}, ["other"]), ({active: "dep", ignored: "other"}, ["dep"]),
                                ({active: "dep"}, ["dep"])):
            for path in (active, ignored):
                path.unlink(missing_ok=True)
            for path, crate in files.items():
                path.write_text(patch(crate))
            self.assertEqual(self.unrecorded(), expected)

    def test_check_writes_results_and_fails_for_an_unrecorded_crate(self):
        self.record(NO_CHRONO)
        results, output = self.root / "results.json", self.root / "output"
        client = mock.Mock()
        client.return_value.json_lines.side_effect = lambda path: self.index[path.rsplit("/", 1)[1]]
        arguments = ["vendored_crates.py", "check", "--root", str(self.root), "--results", str(results)]
        for manifest, code in (("", 0), ('[patch.crates-io]\nrmcp = { path = "x" }\n', 1)):
            (self.root / "Cargo.toml").write_text(manifest)
            with (mock.patch.object(vendored, "Client", client), mock.patch("sys.argv", arguments),
                  mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(self.root / "summary")}),
                  contextlib.redirect_stdout(io.StringIO()) as printed):
                self.assertEqual(vendored.main(), code)
            self.assertIn("oauth2 5.0.0: still needed", printed.getvalue())
        self.assertEqual(output.read_text(), "compared=true\n" * 2)
        self.assertEqual(vendored.load_results(results)[0].release, "5.1.0")

    def test_only_a_deliberately_empty_record_lets_the_last_issue_be_closed(self):
        results, output = self.root / "results.json", self.root / "output"
        arguments = ["vendored_crates.py", "check", "--root", str(self.root), "--results", str(results)]
        with (mock.patch("sys.argv", arguments), mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}),
              contextlib.redirect_stdout(io.StringIO())):
            for slip in ("schema = 1\n[crate]", 'schema = 1\ncrate = ""', "schema = 1\ncrate = 0", 'schema = 1\ncrate = ["oauth2"]',
                         "schema = true", "schema = 1.0", 'schema = "1"', ""):
                (self.root / ".github/vendored-crates.toml").write_text(slip)
                with self.assertRaisesRegex(vendored.ChainError, "needs"):
                    vendored.main()
            self.assertFalse(output.exists() or results.exists())
            (self.root / ".github/vendored-crates.toml").write_text("schema = 1\n")
            self.assertEqual(vendored.main(), 0)
        self.assertEqual(output.read_text(), "compared=true\n")
        self.assertEqual(vendored.load_results(results), [])


class FakeGitHub:
    """Hold issues, and apply each write to them."""

    def __init__(self, *issues):
        self.issues, self.writes = list(issues), []

    def json(self, route):
        if route.rpartition("/")[2].isdigit():
            return next(issue for issue in self.issues if route.endswith(f"/issues/{issue['number']}"))
        assert "creator=github-actions%5Bbot%5D" in route
        page = int(route.rpartition("&page=")[2])
        return self.issues[(page - 1) * 100 : page * 100]

    def send(self, method, route, payload):
        self.writes.append((method, route, payload))
        if method == "POST":
            self.issues.insert(0, {"number": 900, "state": "open", "user": {"login": vendored.BOT}, **payload})
            return 201, b'{"number": 900}'
        number = int(route.rpartition("/")[2])
        issue = next(issue for issue in self.issues if issue["number"] == number)
        issue.update(payload, **({"closed_by": {"login": vendored.BOT}} if payload.get("state") == "closed" else {}))
        return 200, b"{}"


class NotifyTests(unittest.TestCase):
    @staticmethod
    def result(release="6.0.0", ready=True, crate="oauth2"):
        return vendored.Result(crate, "5.0.0", "src/oauth", "5.x needs chrono", release, (vendored.Finding(ready, "about chrono"),))

    def notify(self, api, *results):
        before = len(api.writes)
        vendored.notify("ThreatFlux/app", list(results), api)
        return api.writes[before:]

    def test_one_issue_is_opened_once_and_edited_in_place(self):
        api = FakeGitHub()
        (method, route, payload), = self.notify(api, self.result())
        self.assertEqual((method, route), ("POST", "/repos/ThreatFlux/app/issues"))
        self.assertIn("oauth2@6.0.0", payload["body"])
        self.assertEqual(self.notify(api, self.result()), [])
        (method, route, payload), = self.notify(api, self.result("6.1.0"))
        self.assertEqual((method, route), ("PATCH", "/repos/ThreatFlux/app/issues/900"))
        self.assertIn("6.1.0", payload["title"])
        self.assertNotIn("state", payload)

    def test_nothing_is_written_while_a_crate_is_still_needed(self):
        self.assertEqual(self.notify(FakeGitHub(), self.result(ready=False)), [])

    def test_an_issue_that_a_person_closed_waits_for_a_newer_release(self):
        api = FakeGitHub()
        self.notify(api, self.result())
        api.issues[0]["state"] = "closed"
        self.assertEqual(self.notify(api, self.result()), [])
        (_, _, payload), = self.notify(api, self.result("6.0.1"))
        self.assertEqual(payload["state"], "open")

    def test_a_release_that_no_longer_qualifies_closes_the_issue_until_it_does_again(self):
        api = FakeGitHub()
        self.notify(api, self.result())
        (_, _, payload), = self.notify(api, self.result("5.1.0", ready=False))
        self.assertEqual((payload["state"], payload["state_reason"]), ("closed", "not_planned"))
        self.assertEqual(self.notify(api, self.result("5.1.0", ready=False)), [])
        (_, _, payload), = self.notify(api, self.result())
        self.assertEqual(payload["state"], "open")
        self.assertNotIn(vendored.WITHDRAWN, payload["body"])

    def test_a_crate_that_left_the_record_closes_its_issue(self):
        api = FakeGitHub()
        self.notify(api, self.result(), self.result(crate="rmcp"))
        api.issues[1]["number"] = 901
        (_, route, payload), = self.notify(api, self.result(crate="rmcp"))
        self.assertEqual((route, payload["state"]), ("/repos/ThreatFlux/app/issues/901", "closed"))
        # Nobody declined the release, so a restored entry reopens the issue. A close by hand still holds.
        # If a person reopens it and closes it again meanwhile, that close holds too.
        for closer in ({"login": "someone"}, None):
            api.issues[1]["closed_by"] = closer
            self.assertEqual(self.notify(api, self.result(), self.result(crate="rmcp")), [])
        api.issues[1]["closed_by"] = {"login": vendored.BOT}
        (_, route, payload), = self.notify(api, self.result(), self.result(crate="rmcp"))
        self.assertEqual((route, payload["state"]), ("/repos/ThreatFlux/app/issues/901", "open"))
        api.issues[1]["state"] = "closed"
        self.assertEqual(self.notify(api, self.result(crate="rmcp")), [])
        self.assertEqual(self.notify(api, self.result(), self.result(crate="rmcp")), [])

    def test_a_second_issue_for_a_crate_is_closed(self):
        api = FakeGitHub()
        self.notify(api, self.result())
        api.issues.append({**api.issues[0], "number": 899})
        (_, route, payload), = self.notify(api, self.result())
        self.assertEqual((route, payload["state"]), ("/repos/ThreatFlux/app/issues/899", "closed"))
        self.assertEqual(self.notify(api, self.result()), [])

    def test_other_issues_with_the_marker_are_never_touched(self):
        body = vendored.body_for(self.result())
        foreign = {"number": 1, "state": "open", "title": "x", "body": body, "user": {"login": "someone"}}
        pull = {"number": 2, "state": "open", "title": "x", "body": body, "user": {"login": vendored.BOT}, "pull_request": {}}
        plain = {"number": 3, "state": "open", "title": "x", "body": None, "user": {"login": vendored.BOT}}
        # The crate's own issue can be on a later page.
        own = {"number": 4, "state": "closed", "title": "x", "body": body, "user": {"login": vendored.BOT}}
        self.assertEqual(self.notify(FakeGitHub(foreign, pull, *[plain] * 98, own), self.result()), [])
        (method, _, _), = self.notify(FakeGitHub(foreign, pull, plain), self.result())
        self.assertEqual(method, "POST")


if __name__ == "__main__":
    unittest.main()

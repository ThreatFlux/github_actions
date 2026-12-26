"""Exercise the crate chain with faked registries and a fake GitHub API."""

import base64
import json
import tempfile
import unittest
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path
from unittest import mock

import dependent_update as chain

NOW = datetime(2026, 12, 25, 20, 0, tzinfo=UTC)
LISTED = {"base-one": ("base-one",), "base-two": ("base-two",)}
MANIFEST = """[package]
name = "app"
version = "1.0.0"

[dependencies]
# base-one = "0.4.1" in a comment is not a requirement
base-one = { version = "0.4.1", features = ["serde"] }
base-two = "1.0.0"
"""
LOCK = """version = 4

[[package]]
name = "base-one"
version = "0.4.1"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "base-two"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""


def release(version, published="2026-12-25T18:00:00Z", yanked=False):
    return {"vers": version, "pubtime": published, "yanked": yanked}


class PlanTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        (self.root / "Cargo.toml").write_text(MANIFEST)
        (self.root / "Cargo.lock").write_text(LOCK)
        self.index = {"base-one": [release("0.4.1")], "base-two": [release("1.0.0")]}
        self.pulls = {"base-one": [], "base-two": []}
        self.main = {"base-one": "0.4.1", "base-two": "1.0.0"}
        self.own = {"open": [], "closed": []}
        self.virtual, self.unreachable = "base-two", False

    def github(self, route):
        repository = route.split("/")[3]
        if self.unreachable and repository != "app":
            raise chain.ChainError("HTTP 404")
        if "/pulls?" in route:
            listed = self.own["open" if "state=open" in route else "closed"] if repository == "app" else self.pulls[repository]
            page = int(route.partition("&page=")[2] or 1)
            return listed[(page - 1) * 100 : page * 100]
        section = "[workspace.package]" if repository == self.virtual else f'[package]\nname = "{repository}"'
        return {"content": base64.b64encode(f'{section}\nversion = "{self.main[repository]}"\n'.encode()).decode()}

    def close_by_hand(self, targets, **extra):
        self.own["closed"].append({
            "number": 3, "merged_at": None, "body": f"text\n<!-- crate-chain: {targets} -->\n",
            "head": {"ref": "automation/crate-chain/x", "repo": {"full_name": "ThreatFlux/app"}}, **extra})

    def plan(self, wait=72):
        return chain.make_plan(
            self.root, "ThreatFlux/app", LISTED, index=lambda path: self.index[path.rsplit("/", 1)[1]],
            github=self.github, now=NOW, max_wait_hours=wait,
        )

    def open_release(self, repository, owner="ThreatFlux", ref="automation/release"):
        self.pulls[repository] = [{"number": 7, "head": {"ref": ref, "repo": {"full_name": f"{owner}/{repository}"}}}]

    def test_nothing_newer_means_nothing_to_do(self):
        self.open_release("base-two")
        self.assertEqual(self.plan().action, "none")

    def test_a_settled_release_is_proposed(self):
        self.index["base-one"].append(release("0.4.2"))
        plan = self.plan()
        self.assertEqual((plan.action, plan.updates[0].target, plan.updates[0].new_requirement), ("propose", "0.4.2", ""))

    def test_another_release_in_progress_holds_the_update(self):
        self.index["base-one"].append(release("0.4.2"))
        for ref in ("automation/release", "automation/release/auto"):
            self.open_release("base-two", ref=ref)
            self.assertEqual(self.plan().action, "wait")

    def test_a_release_older_than_the_first_page_still_holds_the_update(self):
        self.index["base-one"].append(release("0.4.2"))
        other = {"number": 1, "head": {"ref": "dependabot/x", "repo": {"full_name": "ThreatFlux/base-two"}}}
        for newer in (99, 100, 250):
            with self.subTest(newer=newer):
                self.open_release("base-two")
                self.pulls["base-two"] = [other] * newer + self.pulls["base-two"]
                self.assertEqual(self.plan().action, "wait")

    def test_a_merged_release_that_is_not_published_yet_holds_the_update(self):
        self.index["base-one"].append(release("0.4.2"))
        self.main["base-two"] = "1.0.1"
        self.assertEqual(self.plan().action, "wait")

    def test_frequent_releases_do_not_restart_the_wait(self):
        self.index["base-one"] += [release("0.4.2", published="2026-12-22T19:00:00Z"), release("0.4.3")]
        self.open_release("base-two")
        plan = self.plan()
        self.assertEqual((plan.action, plan.updates[0].target), ("propose", "0.4.3"))

    def test_a_version_a_person_closed_stays_closed_and_cannot_end_the_wait(self):
        self.index["base-two"].append(release("2.0.0", published="2026-12-01T00:00:00Z"))
        self.close_by_hand("base-two@2.0.0")
        self.assertEqual(self.plan().action, "none")
        self.index["base-one"].append(release("0.4.2"))
        plan = self.plan()
        self.assertEqual([update.crate for update in plan.updates], ["base-one"])
        self.open_release("base-two")
        self.assertEqual(self.plan().action, "wait")

    def test_a_refused_version_does_not_use_up_its_successors_wait(self):
        self.index["base-one"] += [release("0.4.2", published="2026-12-19T18:00:00Z"), release("0.4.3")]
        self.open_release("base-two")
        self.assertEqual(self.plan().action, "propose", "0.4.2 has waited six days")
        self.close_by_hand("base-one@0.4.2")
        plan = self.plan()
        self.assertEqual((plan.action, plan.updates[0].target), ("wait", "0.4.3"))

    def test_replaced_and_merged_pull_requests_are_not_refusals(self):
        self.index["base-one"].append(release("0.4.2"))
        self.close_by_hand("base-one@0.4.2", body=f"<!-- crate-chain: base-one@0.4.2 -->{chain.REPLACED}")
        self.close_by_hand("base-one@0.4.2", merged_at="2026-12-25T00:00:00Z")
        self.assertEqual(self.plan().action, "propose")

    def test_a_refusal_older_than_the_first_page_still_counts(self):
        self.index["base-one"].append(release("0.4.2"))
        other = {"number": 1, "head": {"ref": "dependabot/x", "repo": {"full_name": "ThreatFlux/app"}}}
        for newer in (99, 100, 250):
            with self.subTest(newer=newer):
                self.own["closed"] = [other] * newer
                self.close_by_hand("base-one@0.4.2")
                self.assertEqual(self.plan().action, "none")

    def test_an_open_pull_request_nobody_needs_is_retired(self):
        self.own["open"] = [{"number": 4, "head": {"ref": "automation/crate-chain/x", "repo": {"full_name": "ThreatFlux/app"}}}]
        self.assertEqual(self.plan().action, "retire")

    def test_a_stuck_release_stops_holding_after_the_limit(self):
        self.index["base-one"].append(release("0.4.2", published="2026-12-22T19:00:00Z"))
        self.open_release("base-two")
        plan = self.plan()
        self.assertEqual(plan.action, "propose")
        self.assertIn("not waiting any longer", plan.reasons[0])

    def test_an_urgent_run_does_not_wait(self):
        self.index["base-one"].append(release("0.4.2"))
        self.open_release("base-two")
        self.assertEqual(self.plan(wait=0).action, "propose")
        self.unreachable = True
        self.assertEqual(self.plan(wait=0).action, "propose", "the fix is already on crates.io")
        with self.assertRaises(chain.ChainError):
            self.plan()

    def test_a_fork_cannot_hold_the_chain(self):
        self.index["base-one"].append(release("0.4.2"))
        self.open_release("base-two", owner="someone")
        self.assertEqual(self.plan().action, "propose")

    def test_the_root_version_is_compared_with_its_own_crate(self):
        self.index["base-one"].append(release("0.4.2"))
        extra = LOCK.split("\n\n")[2].replace("base-two", "base-extra")
        # A workspace without a root package shares the highest version.
        for virtual, version in (("base-two", "0.2.0"), ("", "0.2.0"), ("", "2.0.0")):
            with self.subTest(virtual=virtual, version=version), \
                    mock.patch.dict(LISTED, {"base-two": ("base-extra", "base-two")}):
                self.virtual, self.index["base-extra"] = virtual, [release(version)]
                (self.root / "Cargo.lock").write_text(LOCK + "\n" + extra.replace("1.0.0", version))
                self.main["base-two"] = "1.0.0"
                self.assertEqual(self.plan().action, "propose", "1.0.0 is live")
                self.main["base-two"] = "1.0.1"
                self.assertEqual(self.plan().action, "wait")

    def test_build_metadata_stays_in_the_target(self):
        self.index["base-one"].append(release("0.5.0+build.7"))
        plan = self.plan()
        self.assertEqual((plan.updates[0].target, plan.updates[0].new_requirement), ("0.5.0+build.7", "0.5.0"))
        with mock.patch.object(chain.subprocess, "run", side_effect=lambda *_, **__: (self.root / "Cargo.lock").write_text(
                LOCK.replace('"0.4.1"', '"0.5.0+build.7"'))):
            chain.apply(self.root, plan)
        (self.root / "Cargo.toml").write_text(MANIFEST)
        (self.root / "Cargo.lock").write_text(LOCK)
        self.close_by_hand("base-one@0.5.0+build.7")
        plan = self.plan()
        self.assertEqual(plan.action, "none")
        self.assertIn("base-one 0.5.0+build.7 was proposed and closed; waiting for its next version", plan.reasons)

    def test_yanked_and_prerelease_versions_are_ignored(self):
        self.index["base-one"] += [release("0.4.2", yanked=True), release("0.5.0-rc.1")]
        self.assertEqual(self.plan().action, "none")

    def test_an_incompatible_release_changes_the_requirement(self):
        self.index["base-one"].append(release("0.5.0"))
        plan = self.plan()
        self.assertEqual(plan.updates[0].new_requirement, "0.5.0")

        calls = []

        def cargo(arguments, check):
            self.assertIs(check, "--workspace" in arguments)
            calls.append(arguments[4:])
            version = "0.5.1" if len(calls) == 1 else "0.5.0"
            (self.root / "Cargo.lock").write_text(LOCK.replace('"0.4.1"', f'"{version}"'))

        with mock.patch.object(chain.subprocess, "run", side_effect=cargo):
            chain.apply(self.root, plan)
        self.assertEqual(calls, [["--workspace"], ["--package", "base-one@0.5.1", "--precise", "0.5.0"]])
        text = (self.root / "Cargo.toml").read_text()
        self.assertIn('base-one = { version = "0.5.0", features = ["serde"] }', text)
        self.assertIn('# base-one = "0.4.1" in a comment', text)

    def test_a_second_version_that_another_dependency_needs_is_left_alone(self):
        older = LOCK.replace('"0.4.1"', '"0.3.9"').split("[[package]]")[1]
        (self.root / "Cargo.lock").write_text(LOCK + "\n[[package]]" + older)
        self.assertEqual(self.plan().action, "none")
        self.index["base-one"].append(release("0.4.2"))
        plan = self.plan()
        self.assertEqual((plan.action, plan.updates[0].current), ("propose", "0.4.1"))

        def cargo(arguments, check):
            self.assertEqual(arguments[4:], ["--package", "base-one@0.4.1", "--precise", "0.4.2"])
            (self.root / "Cargo.lock").write_text((LOCK + "\n[[package]]" + older).replace('"0.4.1"', '"0.4.2"'))

        with mock.patch.object(chain.subprocess, "run", side_effect=cargo):
            chain.apply(self.root, plan)

    def resolver(self, needs, first=None):
        """Fake Cargo: an exact update also moves what it ``needs``, and moves nothing until what comes ``first`` did."""
        def cargo(arguments, check):
            lock = self.root / "Cargo.lock"
            crate, target = arguments[5].split("@")[0], arguments[7]
            if first and crate in first and first[crate] not in chain.published_packages(self.root):
                return
            for name, version in ((crate, target), *needs.get(crate, ())):
                head, _, tail = lock.read_text().partition(f'name = "{name}"\nversion = "')
                lock.write_text(f'{head}name = "{name}"\nversion = "{version}{tail[tail.index(chr(34)):]}')
        return mock.patch.object(chain.subprocess, "run", side_effect=cargo)

    def test_a_closed_version_cannot_return_through_another_update(self):
        self.index["base-one"].append(release("0.4.2"))
        self.index["base-two"].append(release("1.0.1"))
        self.close_by_hand("base-one@0.4.2")
        with self.resolver({"base-two": [("base-one", "0.4.2")]}):
            plan = chain.apply_accepted(self.root, self.plan())
        self.assertEqual((plan.action, plan.updates), ("wait", ()))
        self.assertIn("base-two 1.0.1 needs base-one@0.4.2, which was proposed and closed", plan.reasons)
        self.assertEqual(((self.root / "Cargo.toml").read_text(), (self.root / "Cargo.lock").read_text()), (MANIFEST, LOCK))

    def test_an_update_that_needs_a_closed_version_does_not_hold_the_others(self):
        self.index["base-one"].append(release("0.4.2"))
        self.index["base-two"].append(release("1.0.1"))
        self.close_by_hand("helper@0.1.1")
        (self.root / "Cargo.lock").write_text(LOCK + LOCK.split("\n\n")[2].replace("base-two", "helper").replace("1.0.0", "0.1.0"))
        with self.resolver({"base-two": [("helper", "0.1.1")]}):
            plan = chain.apply_accepted(self.root, self.plan())
        self.assertEqual((plan.action, [update.crate for update in plan.updates]), ("propose", ["base-one"]))
        self.assertEqual(chain.published_packages(self.root), [("base-one", "0.4.2"), ("base-two", "1.0.0"), ("helper", "0.1.0")])

    def test_updates_that_need_each_other_stay_together(self):
        third, helper = (LOCK.split("\n\n")[2].replace("base-two", name) for name in ("base-three", "helper"))
        (self.root / "Cargo.toml").write_text(MANIFEST + 'base-three = "1.0.0"\n')
        (self.root / "Cargo.lock").write_text("\n".join((LOCK, third, helper)))
        for crate, version in (("base-one", "0.4.2"), ("base-two", "1.0.1"), ("base-three", "1.0.1")):
            self.index.setdefault(crate, [release("1.0.0")]).append(release(version))
        self.close_by_hand("helper@1.0.1")

        # base-one cannot move while the old base-two is locked, and base-three needs the closed helper.
        with self.resolver({"base-three": [("helper", "1.0.1")]},
                           first={"base-one": ("base-two", "1.0.1")}), \
                mock.patch.dict(LISTED, {"base-two": ("base-two", "base-three")}):
            plan = chain.apply_accepted(self.root, self.plan())
        self.assertEqual((plan.action, [update.crate for update in plan.updates]), ("propose", ["base-one", "base-two"]))
        self.assertEqual(plan.reasons, ("base-three 1.0.1 needs helper@1.0.1, which was proposed and closed",))
        self.assertEqual([version for _, version in chain.published_packages(self.root)], ["0.4.2", "1.0.1", "1.0.0", "1.0.0"])

    def test_an_update_that_needs_a_held_one_is_held_too(self):
        self.index["base-one"].append(release("0.4.2"))
        self.index["base-two"].append(release("1.0.1"))
        self.close_by_hand("helper@1.0.1")
        (self.root / "Cargo.lock").write_text(LOCK + "\n" + LOCK.split("\n\n")[2].replace("base-two", "helper"))
        with self.resolver({"base-two": [("helper", "1.0.1")]}, first={"base-one": ("base-two", "1.0.1")}):
            plan = chain.apply_accepted(self.root, self.plan())
        self.assertEqual((plan.action, plan.updates), ("wait", ()))
        self.assertIn("base-one 0.4.2 is held: Cargo.lock did not move to the planned version of base-one", plan.reasons)

    def test_updates_that_only_move_together_are_kept_together(self):
        (self.root / "Cargo.toml").write_text(MANIFEST + 'base-three = "1.0.0"\n')
        third, helper = (LOCK.split("\n\n")[2].replace("base-two", name) for name in ("base-three", "helper"))
        (self.root / "Cargo.lock").write_text("\n".join((LOCK, third, helper)))
        for crate, version in (("base-one", "0.5.0"), ("base-two", "2.0.0"), ("base-three", "1.0.1")):
            self.index.setdefault(crate, [release("1.0.0")]).append(release(version))
        self.close_by_hand("helper@1.0.1")

        def cargo(arguments, check):
            """Accept the new requirements of base-one and base-two only when both changed."""
            manifest, lock = (self.root / "Cargo.toml").read_text(), self.root / "Cargo.lock"
            if "--workspace" not in arguments:
                lock.write_text(lock.read_text().replace(third, third.replace("1.0.0", "1.0.1")).replace(
                    helper, helper.replace("1.0.0", "1.0.1")))
            elif ('"0.5.0"' in manifest) != ('"2.0.0"' in manifest):
                raise chain.subprocess.CalledProcessError(101, arguments)
            else:
                old = LOCK.split("\n\n")[2]
                lock.write_text(lock.read_text().replace('"0.4.1"', '"0.5.0"').replace(old, old.replace("1.0.0", "2.0.0")))

        with mock.patch.object(chain.subprocess, "run", side_effect=cargo), \
                mock.patch.dict(LISTED, {"base-two": ("base-two", "base-three")}):
            plan = chain.apply_accepted(self.root, self.plan())
        self.assertEqual((plan.action, [update.crate for update in plan.updates]), ("propose", ["base-one", "base-two"]))
        self.assertEqual(plan.reasons, ("base-three 1.0.1 needs helper@1.0.1, which was proposed and closed",))
        self.assertEqual([version for _, version in chain.published_packages(self.root)], ["0.5.0", "2.0.0", "1.0.0", "1.0.0"])

    def plan_for(self, count, refused=()):
        """Return a plan that moves this many crates from 1.0.0 to 1.0.1, and lock them."""
        block = LOCK.split("\n\n")[2]
        crates = [f"crate-{number}" for number in range(count)]
        (self.root / "Cargo.toml").write_text(MANIFEST + "".join(f'{crate} = "1.0.0"\n' for crate in crates))
        (self.root / "Cargo.lock").write_text("\n".join([LOCK, *(block.replace("base-two", name) for name in (*crates, "helper"))]))
        return chain.Plan("propose", tuple(chain.Update(crate, "1.0.0", "1.0.1", "") for crate in crates), (), (), refused)

    def test_a_search_that_ends_early_still_keeps_what_works(self):
        plan = self.plan_for(8, ("helper@1.0.1",))
        with self.resolver({f"crate-{number}": [("helper", "1.0.1")] for number in range(3)}) as cargo:
            plan = chain.apply_accepted(self.root, plan)
        self.assertEqual([update.crate for update in plan.updates], [f"crate-{number}" for number in range(3, 8)])
        self.assertIn("stopped after 64 combinations", plan.reasons[0])
        self.assertEqual(len(plan.reasons), 4)
        self.assertLess(cargo.call_count, 600)
        self.assertNotIn(("helper", "1.0.1"), chain.published_packages(self.root))

    def test_an_update_cargo_cannot_resolve_does_not_hold_the_others(self):
        plan = self.plan_for(3)
        with self.resolver({}, first={"crate-1": ("absent", "1.0.0")}):
            kept = chain.apply_accepted(self.root, plan)
            self.assertEqual((kept.action, [update.crate for update in kept.updates]), ("propose", ["crate-0", "crate-2"]))
            self.assertEqual(kept.reasons, ("crate-1 1.0.1 is held: Cargo.lock did not move to the planned version of crate-1",))
        with self.resolver({}, first={crate.crate: ("absent", "1.0.0") for crate in plan.updates}), \
                self.assertRaisesRegex(chain.ChainError, "crate-0 1.0.1 is held.*crate-2 1.0.1 is held"):
            chain.apply_accepted(self.root, self.plan_for(3))

    def test_the_proposed_lockfile_is_the_one_that_was_checked(self):
        plan = self.plan_for(2, ("helper@1.0.1",))
        needs = {"crate-1": [("helper", "1.0.1")]}
        with self.resolver(needs) as cargo:
            resolve = cargo.side_effect

            def publish_later(arguments, check):
                """Once crate-0 was tried alone, a new release makes it need the closed version too."""
                resolve(arguments, check)
                locked = chain.published_packages(self.root)
                if ("crate-0", "1.0.1") in locked and ("crate-1", "1.0.0") in locked and cargo.call_count > 2:
                    needs["crate-0"] = [("helper", "1.0.1")]

            cargo.side_effect = publish_later
            plan = chain.apply_accepted(self.root, plan)
        self.assertEqual((plan.action, [update.crate for update in plan.updates]), ("propose", ["crate-0"]))
        self.assertIn(("helper", "1.0.0"), chain.published_packages(self.root))

    def test_the_same_version_from_elsewhere_does_not_excuse_a_closed_one(self):
        locked, other = (LOCK.split("\n\n")[2].replace("base-two", "helper").replace("1.0.0", version) for version in ("0.1.0", "0.1.1"))
        for source in ("git+https://example.com/helper#0a", "registry+https://example.com/index", "sparse+https://example.com/index/"):
            with self.subTest(source=source):
                self.setUp()
                self.index["base-two"].append(release("1.0.1"))
                self.close_by_hand("helper@0.1.1")
                other_source = other.replace("registry+https://github.com/rust-lang/crates.io-index", source)
                (self.root / "Cargo.lock").write_text("\n".join((LOCK, locked, other_source)))
                with self.resolver({"base-two": [("helper", "0.1.1")]}):
                    self.assertEqual(chain.apply_accepted(self.root, self.plan()).action, "wait")

    def test_a_closed_version_that_main_already_has_holds_nothing(self):
        self.index["base-two"].append(release("1.0.1"))
        self.close_by_hand("base-one@0.4.1")
        with self.resolver({}):
            plan = self.plan()
            self.assertEqual(chain.apply_accepted(self.root, plan), plan)
        self.assertEqual([update.crate for update in plan.updates], ["base-two"])

    def test_an_update_can_need_another_one_first(self):
        self.index["base-one"].append(release("0.4.2"))
        self.index["base-two"].append(release("1.0.1"))
        with self.resolver({}, first={"base-one": ("base-two", "1.0.1")}):
            chain.apply(self.root, self.plan())
        self.assertEqual(chain.published_packages(self.root), [("base-one", "0.4.2"), ("base-two", "1.0.1")])

    def test_a_lockfile_that_did_not_move_is_an_error(self):
        self.index["base-one"].append(release("0.4.2"))
        with mock.patch.object(chain.subprocess, "run"), self.assertRaisesRegex(chain.ChainError, "did not move"):
            chain.apply(self.root, self.plan())


class RuleTests(unittest.TestCase):
    def test_caret_requirements(self):
        for requirement, version, expected in (
            ("0.4.1", (0, 4, 2), True), ("0.4.1", (0, 5, 0), False), ("1.0.0", (1, 9, 0), True),
            ("1.0.0", (2, 0, 0), False), ("0.4", (0, 4, 0), True), ("0.0.3", (0, 0, 4), False),
            ("1", (1, 4, 0), True), ("0.4.2", (0, 4, 1), False),
        ):
            with self.subTest(requirement=requirement, version=version):
                self.assertIs(chain.accepts(requirement, version), expected)

    def test_other_requirement_operators_are_left_to_a_person(self):
        for requirement in ("=0.4.1", "~0.4", ">=0.4, <0.6", "*"):
            with self.subTest(requirement=requirement), self.assertRaises(chain.ChainError):
                chain.accepts(requirement, (0, 4, 2))

    def test_a_requirement_is_rewritten_in_each_toml_form(self):
        for before in (
            '[dependencies]\nbase-one = "0.4.1" # kept\n',
            "[dependencies]\nbase-one = '0.4.1'\nbase-one-more = '0.4.1'\n",
            "[dependencies]\n'base-one' = { features = ['x'], version = '0.4.1' }\n",
            '[dependencies]\nbase-one.version = "0.4.1"\nbase-one.features = ["x"]\n',
            '[dependencies.base-one]\nfeatures = [\n  "x",\n]\nversion = "0.4.1"\n[dependencies.other]\nversion = "0.4.1"\n',
            '[workspace.dependencies]\nbase-one = "0.4.1"\n[dependencies]\nbase-one.workspace = true\n',
        ):
            with self.subTest(before=before):
                after = chain.rewrite_requirement(before, "base-one", "0.4.1", "0.5.0")
                self.assertEqual(after, before.replace("0.4.1", "0.5.0", 1))
        shared = '[dependencies]\nbase-one = "0.4.1"\n[dev-dependencies]\nbase-one = { version = "0.4.1", features = ["x"] }\n'
        self.assertEqual(chain.rewrite_requirement(shared, "base-one", "0.4.1", "0.5.0"), shared.replace("0.4.1", "0.5.0"))
        target = "[target.'cfg(unix)'.build-dependencies]\nbase-one = '0.4.1'\n"
        self.assertEqual(chain.rewrite_requirement(shared + target, "base-one", "0.4.1", "0.5.0"),
                         (shared + target).replace("0.4.1", "0.5.0"))

    def test_only_a_requirement_is_rewritten(self):
        other = '[package.metadata]\nbase-one = "0.4.1"\n[package.metadata.x.base-one]\nversion = "0.4.1"\n'
        after = chain.rewrite_requirement(other + '[dependencies]\nbase-one = "0.4.1"\n' + other.replace("package", "workspace"),
                                          "base-one", "0.4.1", "0.5.0")
        self.assertEqual(after.count("0.4.1"), 4)
        for unclear in (
            '[dependencies]\n"base\\u002Done" = "0.4.1"\n',
            '[workspace]\ndependencies.base-one = "0.4.1"\n',
            '[package.metadata.dependencies]\nbase-one = "0.4.1"\n[dependencies]\nbase-one = "0.4.1"\n',
        ):
            with self.subTest(unclear=unclear), self.assertRaisesRegex(chain.ChainError, "by hand"):
                chain.rewrite_requirement(unclear, "base-one", "0.4.1", "0.5.0")

    def test_upstream_lines(self):
        self.assertEqual(chain.upstreams("FluxEncrypt: fluxencrypt, fluxencrypt-async\n\n"),
                         {"FluxEncrypt": ("fluxencrypt", "fluxencrypt-async")})
        for text in ("", "FluxEncrypt", "../x: y", "..: y", "a/b: y", "a: --config"):
            with self.subTest(text=text), self.assertRaises(chain.ChainError):
                chain.upstreams(text)


class FakeGitHub:
    """Record writes and serve one repository's pull requests."""

    def __init__(self, opened=(), closed=(), mergeable=True, main="b" * 40, on_write=lambda api, route: 201):
        self.opened, self.closed, self.mergeable, self.main = list(opened), list(closed), mergeable, main
        self.on_write, self.writes, self.leftover = on_write, [], "c" * 40

    def json(self, route):
        if "/pulls?state=open" in route:
            return self.opened
        if "/pulls?state=closed" in route:
            return self.closed
        if "/pulls/" in route:
            number = int(route.rsplit("/", 1)[1])
            found = [pull for pull in self.opened if pull["number"] == number]
            return {"mergeable": self.mergeable, "state": "open", **found[0]} if found else {"state": "closed"}
        if "/git/ref/" in route:
            return {"object": {"sha": self.main}}
        if "/commits/automation/" in route:
            return {"commit": {"tree": {"sha": self.leftover}}}
        return {"tree": {"sha": "t" * 40}}

    def send(self, method, route, payload=None, allow=()):
        route = route.removeprefix("/repos/ThreatFlux/app")
        status = self.on_write(self, route)
        self.writes.append((method, route, payload))
        return status, json.dumps({"sha": "c" * 40, "number": 99}).encode()


class ProposeTests(unittest.TestCase):
    PLAN = chain.Plan("propose", (chain.Update("base-one", "0.4.1", "0.4.2", ""),), ())

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        for name in chain.FILES:
            (self.root / name).write_text(name)

    def pull(self, number, ref, repository="ThreatFlux/app"):
        return {"number": number, "head": {"ref": ref, "repo": {"full_name": repository}}}

    def run_propose(self, api, action="propose", seen=None):
        """Run a plan that saw every open chain pull request, unless told which ones it saw."""
        if seen is None:
            seen = tuple(pull["number"] for pull in chain.chain_pulls("ThreatFlux/app", "open", api.json))
        return chain.propose(self.root, "ThreatFlux/app", replace(self.PLAN, action=action, open_pulls=seen), "b" * 40, api)

    def test_it_opens_one_releasing_pull_request(self):
        api = FakeGitHub()
        self.assertEqual(self.run_propose(api), "opened #99")
        method, route, payload = api.writes[-1]
        self.assertEqual((method, route, payload["base"]), ("POST", "/pulls", "main"))
        self.assertEqual(payload["title"], "fix(deps): update base-one to 0.4.2")
        self.assertTrue(payload["head"].startswith("automation/crate-chain/"))

    def test_an_open_proposal_keeps_its_approvals(self):
        for mergeable in (True, None):
            api = FakeGitHub(opened=[self.pull(5, chain.branch_for(self.PLAN) + "-aaaaaaa")], mergeable=mergeable)
            self.assertIn("#5 already proposes", self.run_propose(api))
            self.assertEqual(api.writes, [])

    def test_a_conflicted_or_older_proposal_is_replaced_after_the_new_one_opens(self):
        for ref, mergeable in ((chain.branch_for(self.PLAN) + "-aaaaaaa", False), ("automation/crate-chain/old-1", True)):
            api = FakeGitHub(opened=[self.pull(5, ref)], mergeable=mergeable)
            self.assertEqual(self.run_propose(api), "opened #99")
            routes = [(method, route) for method, route, _ in api.writes]
            self.assertLess(routes.index(("POST", "/pulls")), routes.index(("PATCH", "/pulls/5")))

    def test_a_closed_pull_request_is_read_back_as_refused_unless_replaced(self):
        api = FakeGitHub()
        self.run_propose(api)
        closed = self.pull(99, "automation/crate-chain/x") | {"body": api.writes[-1][2]["body"]}
        self.assertEqual(chain.refused_versions("ThreatFlux/app", FakeGitHub(closed=[closed]).json), {"base-one@0.4.2"})
        api = FakeGitHub(opened=[closed])
        self.run_propose(api)
        closed["body"] = api.writes[-1][2]["body"]
        self.assertEqual(chain.refused_versions("ThreatFlux/app", FakeGitHub(closed=[closed]).json), set())

    def test_a_leftover_is_closed_beside_an_open_proposal(self):
        api = FakeGitHub(opened=[self.pull(5, chain.branch_for(self.PLAN) + "-aaaaaaa"), self.pull(4, "automation/crate-chain/old")])
        self.assertIn("#5 already proposes", self.run_propose(api))
        self.assertEqual([write[1] for write in api.writes], ["/pulls/4"])

    def test_a_change_while_it_writes_still_counts(self):
        old = self.pull(4, "automation/crate-chain/old")

        def closed_during_preparation(api, route):
            if route == "/git/refs":
                api.opened = []
            return 201

        def closed_after_the_new_one_opened(api, route):
            if route == "/pulls":
                api.opened = []
            return 201

        def opened_by_a_parallel_run(api, route):
            if route != "/git/refs":
                return 201
            api.opened = [*api.opened, self.pull(9, chain.branch_for(self.PLAN) + "-bbbbbbb")]
            return 422

        for on_write, result, last in (
            (closed_during_preparation, "#4 opened or closed", "/git/refs"),
            (closed_after_the_new_one_opened, "opened #99", "/pulls"),
            (opened_by_a_parallel_run, "#9 opened or closed", "/git/refs"),
        ):
            with self.subTest(case=on_write.__name__):
                api = FakeGitHub(opened=[old], on_write=on_write)
                self.assertIn(result, self.run_propose(api))
                self.assertEqual(api.writes[-1][1], last)

    def test_a_branch_without_a_pull_request_is_reused_but_never_moved(self):
        api = FakeGitHub(on_write=lambda _, route: 422 if route == "/git/refs" else 201)
        self.assertEqual(self.run_propose(api), "opened #99")
        self.assertEqual([write[:2] for write in api.writes[-2:]], [("POST", "/git/refs"), ("POST", "/pulls")])
        self.assertTrue(api.writes[-1][2]["head"].endswith(f"-{'b' * 7}-{'c' * 12}"), "named after the base and the tree")
        api.leftover, api.writes = "e" * 40, []
        with self.assertRaisesRegex(chain.ChainError, "other content"):
            self.run_propose(api)
        self.assertEqual(api.writes[-1][1], "/git/refs")

    def test_a_version_declined_after_the_plan_is_not_proposed(self):
        declined = self.pull(8, "automation/crate-chain/x") | {"body": "<!-- crate-chain: base-one@0.4.2 -->"}
        api = FakeGitHub(closed=[declined])
        self.assertIn("declined after this plan", self.run_propose(api))
        self.assertEqual(api.writes, [])

    def test_retire_closes_only_chain_pull_requests(self):
        api = FakeGitHub(opened=[self.pull(5, "automation/crate-chain/old"), self.pull(6, "dependabot/x")])
        self.run_propose(api, action="retire")
        self.assertEqual([write[1] for write in api.writes], ["/pulls/5"])

    def test_other_pull_requests_are_never_touched(self):
        api = FakeGitHub(opened=[self.pull(5, "dependabot/cargo/x"), self.pull(6, "automation/crate-chain/old", "fork/app")])
        self.assertEqual(self.run_propose(api), "opened #99")
        self.assertFalse([write for write in api.writes if "/5" in write[1] or "/6" in write[1]])

    def test_a_stale_plan_writes_nothing(self):
        same, old = self.pull(5, chain.branch_for(self.PLAN) + "-aaaaaaa"), self.pull(4, "automation/crate-chain/old")
        for action in ("propose", "retire"):
            for opened in ([], [old], [same, old]):
                with self.subTest(action=action, opened=len(opened)):
                    moved = FakeGitHub(opened=opened, main="d" * 40)
                    self.assertIn("main moved", self.run_propose(moved, action))
                    self.assertEqual(moved.writes, [])
                    newer = FakeGitHub(opened=[self.pull(9, "automation/crate-chain/new"), *opened])
                    seen = tuple(pull["number"] for pull in opened)
                    self.assertIn("#9 opened or closed", self.run_propose(newer, action, seen))
                    self.assertEqual(newer.writes, [])
                    closed = FakeGitHub(opened=opened)
                    self.assertIn("#8 opened or closed", self.run_propose(closed, action, (*seen, 8)))
                    self.assertEqual(closed.writes, [])


if __name__ == "__main__":
    unittest.main()

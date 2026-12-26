"""Exercise the crate chain's pull requests against a fake GitHub API."""

import json
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

import dependent_update as chain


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

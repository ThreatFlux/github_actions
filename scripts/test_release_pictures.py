"""Exercise planning and publishing against a fake GitHub API."""

import argparse
import base64
import io
import json
import os
import re
import shlex
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

import release_pictures as pictures
from release_pictures import PicturesError, Target

WORKFLOWS = Path(__file__).resolve().parents[1] / ".github/workflows"
BASE, HEAD, OLDER = "b" * 40, "a" * 40, "c" * 40
COMMANDS = "demo --version\ndemo serve 'a b'\n"


class FakeGitHub:
    """Serve one pull request and record every write."""

    def __init__(self, comments=(), state="open", heads=(HEAD,), parents=(BASE, OLDER), fail=""):
        self.comments, self.state, self.heads = list(comments), state, list(heads)
        self.parents, self.fail, self.writes = parents, fail, []

    def __call__(self, method, route, payload=None):
        route = route.removeprefix("repos/ThreatFlux/example")
        if method != "GET":
            if self.fail and self.fail in route:
                raise PicturesError(f"{method} {route} failed")
            self.writes.append((method, route, payload))
            return {"sha": f"{len(self.writes):040x}"}
        if route == "/pulls/7":
            head = self.heads.pop(0) if len(self.heads) > 1 else self.heads[0]
            return {"state": self.state, "head": {"sha": head}}
        if route.startswith("/git/commits/"):
            return {"parents": [{"sha": parent} for parent in self.parents]}
        page = int(route.rpartition("page=")[2])
        return self.comments[(page - 1) * 100 : page * 100]


def comment(number, body, login=pictures.AUTHOR):
    """Return a comment as the API lists it."""
    return {"id": number, "user": login and {"login": login}, "body": body}


def recorded(**changes):
    """Return the output of both commands on both commits."""
    def side(version):
        return [
            {"command": "demo --version", "output": f"demo {version}", "ended": "exit code 0"},
            {"command": "demo serve 'a b'", "output": "", "ended": "exit code 1"},
        ]
    return {"before": side("1.0.0"), "after": side("1.1.0"), **changes}


BUILD = "--features cli"
REQUEST = argparse.Namespace(commands=COMMANDS, build=BUILD, packages="", run_id="12-1")
TARGET = Target("ThreatFlux/example", 7, BASE, HEAD, pictures.request_of(REQUEST))


class PicturesTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def plan(self, api, **changes):
        """Run the plan step and return its outputs."""
        output = self.folder / "output"
        output.write_text("")
        args = argparse.Namespace(repository=TARGET.repository, pull=7, head=HEAD, **{**vars(REQUEST), **changes})
        with mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}), redirect_stdout(io.StringIO()):
            self.assertEqual(pictures.plan(args, api), 0)
        return output.read_text()

    def publish(self, api, runs=None, *, captured=True, commands=COMMANDS, build=BUILD, packages="", run_id="12-1"):
        """Run the publish step and return its log."""
        capture, log = self.folder / "capture.json", io.StringIO()
        capture.write_text(json.dumps(recorded() if runs is None else runs))
        args = argparse.Namespace(
            repository=TARGET.repository, pull=7, base=BASE, head=HEAD, commands=commands, build=build, packages=packages,
            captured=captured, capture=capture, run_id=run_id, run_url="https://github.com/ThreatFlux/example/actions/runs/12",
        )
        with redirect_stdout(log):
            self.assertEqual(pictures.publish(args, api), 0)
        return log.getvalue()

    def test_plan_compares_with_the_commit_the_proposal_was_built_on(self):
        self.assertEqual(self.plan(FakeGitHub()), f"needed=true\nreport=true\nbase={BASE}\n")
        with self.assertRaisesRegex(PicturesError, "no parent"):
            self.plan(FakeGitHub(parents=()))

    def test_plan_skips_only_pictures_of_this_commit_by_this_workflow(self):
        done = f"{pictures.done_marker(TARGET)}\n"
        others = [comment(number, "Nice") for number in range(150)]
        for listed, needed in (
            ([*others, comment(900, done)], "false"),
            ([comment(1, done, login="someone")], "true"),
            ([comment(1, done, login=None)], "true"),
            ([comment(1, f"{pictures.MARKER} {OLDER} -->\n")], "true"),
            ([comment(1, f"{pictures.MARKER} missing -->\n")], "true"),
        ):
            with self.subTest(needed=needed, last=listed[-1]):
                self.assertIn(f"needed={needed}\n", self.plan(FakeGitHub(listed)))

    def test_a_corrected_request_gets_new_pictures(self):
        banner = "--config 'env.BANNER=\"ACME CLI\"'"
        for before, after, same in (
            ({}, {"commands": f"# The same ones\n{COMMANDS}"}, True),
            ({}, {"commands": "demo --help"}, False),
            ({}, {"build": "--features cli,net"}, False),
            ({"build": banner}, {"build": banner.replace(" CLI", "  CLI")}, False),
            ({}, {"packages": "jq"}, False),
            # The capture reports this one.
            ({}, {"build": "--features 'cli"}, False),
        ):
            with self.subTest(after=after):
                api = FakeGitHub()
                self.publish(api, **{"commands": "demo --version\ndemo serve 'a b'", **before})
                shown = FakeGitHub([comment(42, api.writes[-1][2]["body"])])
                self.assertIn("needed=false\n", self.plan(shown, **before))
                self.assertIn(f"needed={str(not same).lower()}\n", self.plan(shown, **{**before, **after}))
                log = self.publish(shown, **{**before, **after})
                self.assertEqual("already has the pictures" in log, same)

    def test_an_older_request_for_the_same_commit_does_not_replace_a_newer_one(self):
        for captured in (True, False):
            newer = FakeGitHub()
            self.publish(newer, commands="demo --version\ndemo serve 'a b'", build="--release", captured=captured, run_id="100-1")
            listed = [comment(42, newer.writes[-1][2]["body"])]
            for run_id, written in (("99-2", False), ("100-2", True), ("101-1", True)):
                for result in (True, False):
                    with self.subTest(newer=captured, run_id=run_id, captured=result):
                        api = FakeGitHub(listed)
                        log = self.publish(api, captured=result, run_id=run_id)
                        self.assertEqual(bool(api.writes), written)
                        self.assertEqual("A later run already reported" in log, not written)

    def test_the_last_of_three_requests_decides(self):
        version, usage = {"commands": "demo --version\ndemo serve 'a b'"}, {"commands": "demo --version\ndemo serve 'a b'", "build": "-v"}
        for captured in (True, False):
            listed = []
            # The third wants again what the second replaced.
            for run_id, request in (("98-1", version), ("99-1", usage), ("100-1", version)):
                api = FakeGitHub(listed)
                self.assertIn("needed=true\n", self.plan(api, run_id=run_id, **request))
                self.publish(api, run_id=run_id, captured=captured or run_id != "99-1", **request)
                listed = [comment(42, api.writes[-1][2]["body"])]
            self.assertIn("needed=false\n", self.plan(FakeGitHub(listed), run_id="101-1", **version))
            # It waited so long that a later one went first.
            self.assertIn("needed=false\n", self.plan(FakeGitHub(listed), run_id="99-2", **usage))

    def test_a_request_for_pictures_that_are_there_still_counts_as_the_last_one(self):
        version, usage = {}, {"build": "-v"}
        api = FakeGitHub()
        self.publish(api, run_id="98-1", **version)
        first = api.writes[-1][2]["body"]
        # 99-1 was cancelled before it wrote anything.
        api = FakeGitHub([comment(42, first)])
        self.assertIn("needed=false\nreport=true\n", self.plan(api, run_id="100-1", **version))
        self.assertIn("already has the pictures", self.publish(api, captured=False, run_id="100-1", **version))
        [(method, route, payload)] = api.writes
        self.assertEqual((method, route), ("PATCH", "/issues/comments/42"))
        # The link still leads to the run that made the pictures.
        self.assertEqual(payload["body"], first.replace(f"{HEAD} 98-1 -->", f"{HEAD} 100-1 -->"))
        for captured in (True, False):
            api = FakeGitHub([comment(42, payload["body"])])
            self.assertIn("needed=false\nreport=false\n", self.plan(api, run_id="99-2", **usage))
            self.publish(api, captured=captured, run_id="99-2", **usage)
            self.assertEqual(api.writes, [])

    def test_two_jobs_of_a_run_store_their_pictures_apart(self):
        refs, shown = [], []
        for number, build in enumerate(("-v", "-q", "-v")):
            api = FakeGitHub(shown)
            api.writes = [None] * 10 * number  # So that the commits differ, as on GitHub.
            self.publish(api, build=build)
            refs += [payload["ref"] for write in api.writes if write for _, route, payload in [write] if route == "/git/refs"]
            shown = [comment(42, api.writes[-1][2]["body"])]
        self.assertEqual(len(set(refs)), 3)

    def test_plan_skips_a_commit_that_is_no_longer_proposed(self):
        self.assertIn("needed=false\n", self.plan(FakeGitHub(heads=(OLDER,))))
        self.assertIn("needed=false\n", self.plan(FakeGitHub(state="closed")))

    def test_a_comment_over_the_limit_says_so(self):
        # The line about the run counts too.
        sizes = set()
        for size in range(3195, 3215):
            commands = [f"demo {'x' * size}"] * 10
            entries = [{"command": command, "output": "", "ended": "exit code 0"} for command in commands]
            api = FakeGitHub()
            self.publish(api, {"before": entries, "after": entries}, commands="\n".join(commands), build="", run_id="12345678901-1")
            body = api.writes[-1][2]["body"]
            self.assertLessEqual(len(body), pictures.MAX_COMMENT)
            sizes.add(body.startswith(f"{pictures.MARKER} missing"))
            if not body.startswith(f"{pictures.MARKER} missing"):
                largest = commands, body
        self.assertEqual(sizes, {True, False})
        commands, body = largest
        api = FakeGitHub([comment(42, body)])
        self.publish(api, captured=False, commands="\n".join(commands), build="", run_id="98765432109876-123")
        self.assertIn("98765432109876-123", api.writes[-1][2]["body"])
        self.assertLessEqual(len(api.writes[-1][2]["body"]), pictures.MAX_COMMENT)

    def test_both_pictures_are_stored_on_their_own_ref_and_shown(self):
        api = FakeGitHub()
        self.assertEqual(self.publish(api), "")
        routes = [(method, route) for method, route, _ in api.writes]
        self.assertEqual(routes, [
            ("POST", "/git/blobs"), ("POST", "/git/blobs"), ("POST", "/git/trees"), ("POST", "/git/commits"),
            ("POST", "/git/refs"), ("POST", "/issues/7/comments"),
        ])
        for _, _, blob in api.writes[:2]:
            self.assertTrue(base64.b64decode(blob["content"]).startswith(b"\x89PNG"))
        # A commit of its own: neither on the release branch nor based on it.
        self.assertEqual(api.writes[3][2]["parents"], [])
        commit = f"{4:040x}"
        self.assertEqual(api.writes[4][2], {"ref": f"refs/release-pictures/7/{HEAD}/12-1-{commit}", "sha": commit})
        body = api.writes[5][2]["body"]
        self.assertTrue(body.startswith(f"<!-- release-pictures {HEAD} {TARGET.request} -->\n"))
        address = f"https://github.com/ThreatFlux/example/raw/{commit}"
        before, after = body.index(f"**Before** (base {BASE})"), body.index(f"**After** (head {HEAD})")
        self.assertLess(before, body.index(f"]({address}/before.png)"))
        self.assertLess(body.index(f"]({address}/before.png)"), after)
        self.assertLess(after, body.index(f"]({address}/after.png)"))
        self.assertIn("```text\n$ demo --version\ndemo 1.1.0\n[exit code 0]\n\n$ demo serve 'a b'\n[exit code 1]\n```", body)
        self.assertIn("`cargo build --locked --features cli`", body)

    def test_a_new_commit_replaces_the_comment(self):
        api = FakeGitHub([comment(1, "Nice"), comment(42, f"{pictures.MARKER} {OLDER} -->\nold")])
        self.publish(api)
        self.assertEqual(api.writes[-1][:2], ("PATCH", "/issues/comments/42"))

    def test_a_failed_capture_says_so_instead_of_old_pictures(self):
        for name, options in {
            "build": {"captured": False},
            "one side": {"runs": {"before": []}},
            "other command": {"runs": recorded(after=recorded()["before"][:1])},
            "not text": {"runs": recorded(after=[{"command": "demo --version", "output": 1, "ended": ""}])},
            "extra field": {"runs": recorded(after=[{**recorded()["after"][0], "html": "<b>"}])},
            "too long": {"runs": recorded(after=[{**recorded()["after"][0], "output": "x" * 100_000}])},
        }.items():
            with self.subTest(name):
                api = FakeGitHub([comment(42, f"{pictures.MARKER} {OLDER} -->\nold")])
                log = self.publish(api, **options)
                self.assertIn("::warning::Release pull request #7 has no pictures: ", log)
                [(method, route, payload)] = api.writes
                self.assertEqual((method, route), ("PATCH", "/issues/comments/42"))
                self.assertTrue(payload["body"].startswith(f"{pictures.MARKER} missing -->\n"))
                self.assertIn("No before and after pictures", payload["body"])
                self.assertIn(HEAD, payload["body"])

    def test_pictures_of_the_same_commit_stay_when_another_run_ends_later(self):
        for options in ({"captured": False}, {}):
            api = FakeGitHub([comment(42, f"{pictures.done_marker(TARGET)}\npictures")])
            self.assertIn("already has the pictures", self.publish(api, **options))
            self.assertEqual(api.writes, [])

    def test_a_failed_store_says_so_too(self):
        api = FakeGitHub(fail="/git/refs")
        self.assertIn("::warning::", self.publish(api))
        self.assertIn("missing -->", api.writes[-1][2]["body"])

    def test_an_older_run_leaves_a_newer_commit_or_a_closed_pull_request_alone(self):
        for api in (FakeGitHub(heads=[OLDER]), FakeGitHub(state="closed")):
            self.assertIn("no longer proposes", self.publish(api))
            self.assertEqual(api.writes, [])
        api = FakeGitHub(heads=[HEAD, OLDER])
        self.assertIn("moved on while", self.publish(api))
        self.assertNotIn("comments", " ".join(route for _, route, _ in api.writes))

    def test_output_cannot_leave_its_code_block(self):
        runs = recorded()["before"]
        runs[0]["output"] = "```\n@everyone <!-- x -->\n````"
        text = pictures.transcript("before", runs)
        self.assertTrue(text.startswith("Before:\n\n`````text\n"))
        self.assertTrue(text.endswith("\n`````"))
        runs[0]["output"] = "x" * 60_000
        self.assertLess(len(pictures.transcript("before", runs)), 25_000)

    def test_long_output_hides_no_other_command_and_no_result(self):
        long, serve = "\n".join(["x" * 100] * 250), recorded()["before"][1]
        for outputs in ([long, "ready"], ["ready", long], [long, long], [long] * 10):
            runs = [{**serve, "command": f"demo {number}", "output": output} for number, output in enumerate(outputs)]
            with self.subTest(lengths=[*map(len, outputs)]):
                text = pictures.transcript("before", runs)
                self.assertLess(len(text), 25_000)
                with mock.patch.object(pictures, "draw") as draw:
                    pictures.picture("before", TARGET, runs)
                lines = [line.text for line in draw.call_args.args[2]]
                self.assertLessEqual(len(lines), pictures.MAX_LINES)
                for shown in (text.splitlines(), lines):
                    self.assertEqual([line for line in shown if line.startswith("$ ")], [f"$ {run['command']}" for run in runs])
                    self.assertEqual(shown.count("[exit code 1]"), len(runs))
                    self.assertEqual(shown.count("ready"), outputs.count("ready"))
                    self.assertEqual(sum("left out" in line for line in shown), outputs.count(long))
                    # Each of them still shows a part of its output.
                    self.assertGreaterEqual(shown.count("x" * 100), 5 * outputs.count(long))

    def test_ten_long_commands_all_show_how_they_ended(self):
        runs = [{"command": f"demo {'y' * 1900}", "output": "ready\n" * 40, "ended": "exit code 3"}] * 10
        with mock.patch.object(pictures, "draw") as draw:
            pictures.picture("before", TARGET, runs)
        lines = [line.text for line in draw.call_args.args[2]]
        self.assertLessEqual(len(lines), pictures.MAX_LINES)
        self.assertEqual(lines.count("[exit code 3]"), 10)
        self.assertEqual(lines.count("[the whole command is in the text below]"), 10)

    def test_a_file_that_is_nested_too_deep_is_reported(self):
        (self.folder / "deep.json").write_text("[" * 200_000)
        with self.assertRaises((RecursionError, ValueError)):
            pictures.read_capture(self.folder / "deep.json", ["demo"])
        api, log = FakeGitHub(), io.StringIO()
        args = argparse.Namespace(
            repository=TARGET.repository, pull=7, base=BASE, head=HEAD, commands=COMMANDS, packages="", build="", captured=True,
            capture=self.folder / "deep.json", run_id="12-1", run_url="https://github.com/ThreatFlux/example/actions/runs/12",
        )
        with redirect_stdout(log):
            self.assertEqual(pictures.publish(args, api), 0)
        self.assertIn("::warning::", log.getvalue())
        self.assertIn(f"{pictures.MARKER} missing", api.writes[-1][2]["body"])

    def test_room_that_short_output_leaves_goes_to_the_longer_one(self):
        for sizes, room, given in (
            ([5, 100, 1], 50, [5, 44, 1]), ([100, 100], 50, [25, 25]), ([1, 2], 50, [1, 2]), ([3, 9], -4, [0, 0]), ([], 5, []),
        ):
            with self.subTest(sizes=sizes, room=room):
                self.assertEqual(pictures.shares(sizes, room), given)

    def test_arguments_with_markdown_hide_no_picture(self):
        for argument in ("']'", "'](x)'", "'`a``'", "'<!--'", "'![x]('", r"'\'"):
            with self.subTest(argument):
                command, runs = f"demo --delimiter {argument}", recorded()
                shown = shlex.join(shlex.split(command))
                for side in pictures.SIDES:
                    runs[side] = [{**runs[side][0], "command": shown}]
                api = FakeGitHub()
                self.assertEqual(self.publish(api, runs, commands=command, build=argument), "")
                body, commit = api.writes[-1][2]["body"], f"{4:040x}"
                address = f"https://github.com/ThreatFlux/example/raw/{commit}"
                # Each on a line of its own, with nothing in the label that a command chose.
                self.assertEqual([line for line in body.splitlines() if line.startswith("![")], [
                    f"![Output before this release]({address}/before.png)",
                    f"![Output after this release]({address}/after.png)",
                ])
                self.assertEqual(body.count(f"\n$ {shown}\n"), 2)

    def test_a_code_span_holds_any_text(self):
        self.assertEqual(pictures.code_span("cargo build"), "`cargo build`")
        self.assertEqual(pictures.code_span("a `b`` c"), "``` a `b`` c ```")

    def test_a_comment_always_fits(self):
        runs = recorded()
        for side in pictures.SIDES:
            runs[side][0]["output"] = "`" * 30_000
        api = FakeGitHub()
        self.assertEqual(self.publish(api, runs=runs), "")
        self.assertLess(len(api.writes[-1][2]["body"]), pictures.MAX_COMMENT)
        with mock.patch.object(pictures, "MAX_COMMENT", 500):
            api = FakeGitHub()
            self.assertIn("longer than GitHub allows", self.publish(api))
        self.assertIn("missing -->", api.writes[-1][2]["body"])


class WorkflowTests(unittest.TestCase):
    """Keep repository code and the write token apart."""

    def setUp(self):
        text = (WORKFLOWS / "reusable-release-pictures.yml").read_text(encoding="utf-8")
        self.capture, self.publish = re.split(r"(?m)^  (?:capture|publish):\n", text)[1:]

    def test_the_job_that_runs_repository_code_has_no_secret_and_cannot_write(self):
        self.assertNotIn("secrets.", self.capture)
        self.assertNotIn(": write", self.capture)
        self.assertEqual(self.capture.count("persist-credentials: false"), 2)
        steps = re.split(r"(?m)^      - name: ", self.capture)[1:]
        self.assertEqual([step.splitlines()[0] for step in steps if "github.token" in step], ["Look for pictures of this commit"])
        plan, source = (next(at for at, step in enumerate(steps) if text in step) for text in (" plan ", "path: source"))
        self.assertLess(plan, source)

    def test_the_job_with_the_write_token_never_gets_repository_code(self):
        self.assertEqual(self.publish.count("actions/checkout@"), 1)
        self.assertIn("ref: ${{ job.workflow_sha }}", self.publish)
        self.assertNotIn("cargo", self.publish)
        self.assertNotIn("source", self.publish)

    def test_a_failed_checkout_of_the_release_is_reported_like_a_failed_build(self):
        step = next(step for step in re.split(r"(?m)^      - name: ", self.capture) if "path: source" in step)
        self.assertIn("continue-on-error: true", step)

    def test_one_request_for_a_pull_request_at_a_time_and_none_is_dropped(self):
        before_jobs = (WORKFLOWS / "reusable-release-pictures.yml").read_text(encoding="utf-8").split("\njobs:\n")[0]
        for line in (
            "group: release-pictures-${{ github.repository }}-${{ inputs.pull-request }}",
            "cancel-in-progress: false", "queue: max",
        ):
            self.assertIn(f"\n  {line}\n", before_jobs)
        # A group of their own would wait for itself.
        self.assertNotIn("concurrency:", self.capture + self.publish)

    def test_the_publisher_also_runs_for_pictures_that_are_there(self):
        self.assertIn("      report: ${{ steps.plan.outputs.report }}\n", self.capture)
        self.assertIn("    if: ${{ !cancelled() && needs.capture.outputs.report == 'true' }}\n", self.publish)

    def test_nothing_is_captured_without_the_packages(self):
        self.assertIn("\n        id: packages\n", self.capture)
        step = next(step for step in re.split(r"(?m)^      - name: ", self.capture) if "id: capture\n" in step)
        self.assertIn("&& steps.packages.outcome != 'failure'", step)

    def test_inputs_reach_the_shell_through_the_environment(self):
        for job in (self.capture, self.publish):
            for block in re.findall(r"(?ms)^        run: .*?(?=^      - |\Z)", job):
                self.assertNotIn("${{", block)

    def test_the_release_workflow_asks_for_pictures_only_on_a_pull_request(self):
        text = (WORKFLOWS / "reusable-auto-release.yml").read_text(encoding="utf-8")
        job = text.split("\n  pictures:\n")[1]
        self.assertIn("inputs.release-pictures != '' && needs.release.outputs.release-pr-number != ''", job)
        self.assertIn("head: ${{ needs.release.outputs.commit }}", job)
        self.assertNotIn("secrets", job)


if __name__ == "__main__":
    unittest.main()

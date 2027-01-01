"""Exercise the real reusable workflow gate against fake GitHub event/run data."""

import json
import os
import shlex
import subprocess
import tempfile
import unittest
from pathlib import Path

WORKFLOW = (
    Path(__file__).resolve().parents[1] / ".github/workflows/reusable-auto-release.yml"
)
SHA = "a" * 40


def run_gate_script(script, env):
    """Run a checked-in workflow step against a test-owned fake GitHub CLI."""
    # Only checked-in workflow steps and test-owned fixtures reach stdin. Keep
    # the executable/argv constant; this intentionally tests the actual shell.
    return subprocess.run(  # nosec B603: intentional workflow replay in tests
        ["bash"],
        input=script,
        shell=False,
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


class ReleaseGateTests(unittest.TestCase):
    @staticmethod
    def write_fake_gh(root):
        """Make GitHub queries assert their repository, commit, and event scope."""
        gh = root / "gh"
        gh.write_text(
            "#!/usr/bin/env bash\n"
            'if [[ "$1 $2" == "api --paginate" ]]; then\n'
            '  [[ "$3" == repos/ThreatFlux/example/git/matching-refs/tags/$TAG_PREFIX ]] || exit 28\n'
            '  [[ "$FAKE_TAGS" != unreadable ]] || exit 29\n'
            '  for tag in $FAKE_TAGS; do echo "refs/tags/$tag"; done; exit 0\n'
            "fi\n"
            'if [[ "$1" == api ]]; then\n'
            '  [[ "$DRY_RUN" != true ]] || exit 20\n'
            '  [[ "$2" == repos/ThreatFlux/example/commits/main ]] || exit 21\n'
            '  echo "$FAKE_MAIN_SHA"; exit 0\n'
            "fi\n"
            '[[ "$1 $2" == "run list" ]] || exit 22\n'
            '[[ " $* " == *" --repo=ThreatFlux/example "* ]] || exit 23\n'
            # Current main, once it has moved past the target, holds only a count of runs.
            'if [[ "$FAKE_MAIN_SHA" != "$TARGET_SHA" && " $* " == *" --commit=$FAKE_MAIN_SHA "* ]]; then\n'
            '  [[ " $* " == *" --branch=main --event=push "* && " $* " == *" --jq length "* ]] || exit 30\n'
            '  [[ " $* " != *" --workflow=${FAKE_SKIPPED_ON_MAIN:-none} "* ]] || { echo 0; exit 0; }\n'
            "  echo 1; exit 0\n"
            "fi\n"
            'query_sha="$TARGET_SHA"\n'
            'if [[ "$DRY_RUN" == true && "$EVENT_NAME" == pull_request ]]; then query_sha="$PR_HEAD_SHA"; fi\n'
            '[[ " $* " == *" --commit=$query_sha "* ]] || exit 24\n'
            '[[ " $* " == *"startedAt"* && " $* " == *"attempt"* ]] || exit 27\n'
            'if [[ "$DRY_RUN" == true ]]; then\n'
            '  [[ " $* " != *" --branch="* && " $* " != *" --event="* ]] || exit 25\n'
            "else\n"
            '  [[ " $* " == *" --branch=main "* && " $* " == *" --event=push "* ]] || exit 26\n'
            "fi\n"
            'if [[ " $* " == *" --workflow=Security "* && -n "${FAKE_SECURITY_RUNS_JSON:-}" ]]; then\n'
            '  printf "%s\\n" "$FAKE_SECURITY_RUNS_JSON"; exit 0\n'
            "fi\n"
            'printf "%s\\n" "$FAKE_RUNS_JSON"\n',
            encoding="utf-8",
        )
        gh.chmod(0o755)

    @staticmethod
    def run_record(**overrides):
        record = {
            "databaseId": 1,
            "event": "push",
            "headSha": SHA,
            "headBranch": "main",
            "status": "completed",
            "conclusion": "success",
            "createdAt": "2026-11-12T12:00:00Z",
            "startedAt": "2026-11-12T12:00:00Z",
            "attempt": 1,
            "updatedAt": "2026-11-12T12:00:00Z",
        }
        record.update(overrides)
        if "createdAt" in overrides:
            for field in ["startedAt", "updatedAt"]:
                if field not in overrides:
                    record[field] = record["createdAt"]
        return record

    def gate(self, runs=None, expected_returncode=0, version="0.7.4", **overrides):
        return self.gate_log(runs, expected_returncode, version, **overrides)[0]

    def gate_log(self, runs=None, expected_returncode=0, version="0.7.4", **overrides):
        """Run the gate on a checkout holding ``version``; return its outputs and its log."""
        source = WORKFLOW.read_text(encoding="utf-8")
        step = source.split("      - name: Verify required workflows\n", 1)[1]
        script = step.split("        run: |\n", 1)[1].split("\n      - name:", 1)[0]
        script = "\n".join(line[10:] for line in script.splitlines())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.write_fake_gh(root)
            output = root / "output"
            checkout = root / "checkout"
            checkout.mkdir()
            (checkout / "Cargo.toml").write_text(
                f'[package]\nname = "example"\nversion = "{version}"\n', encoding="utf-8"
            )
            env = dict(os.environ)
            env.update(
                PATH=str(root) + os.pathsep + os.environ["PATH"],
                EVENT_NAME="workflow_run",
                TARGET_SHA=SHA,
                GITHUB_REPOSITORY="ThreatFlux/example",
                GITHUB_OUTPUT=str(output),
                REQUIRED_WORKFLOWS="CI, Security",
                TRIGGER_CONCLUSION="success",
                TRIGGER_REPOSITORY="ThreatFlux/example",
                TRIGGER_EVENT="push",
                TRIGGER_BRANCH="main",
                CURRENT_REF="refs/heads/main",
                DRY_RUN="false",
                PR_HEAD_SHA=SHA,
                FAKE_MAIN_SHA=SHA,
                CREATE_PR="true",
                TAG_PREFIX="v",
                HELPERS=str(WORKFLOW.parents[2] / "scripts"),
                FAKE_TAGS="v0.7.3 v0.7.4",
                FAKE_RUNS_JSON=json.dumps(
                    runs
                    if runs is not None
                    else [
                        self.run_record(
                            conclusion=overrides.pop("FAKE_CONCLUSION", "success")
                        )
                    ]
                ),
            )
            env.update(overrides)
            result = run_gate_script(f"cd {shlex.quote(str(checkout))}\n{script}", env)
            self.assertEqual(result.returncode, expected_returncode, result.stderr)
            written = output.read_text(encoding="utf-8").strip() if output.exists() else ""
            return written, result.stdout

    def test_main_advance_still_releases_a_merged_version_that_passed_its_checks(self):
        outputs = self.gate(version="0.7.5", FAKE_MAIN_SHA="b" * 40)
        self.assertEqual(outputs, "base-advanced=true\nshould-release=true")

    def test_main_advance_waits_for_the_checks_on_the_merged_version(self):
        for status in ["queued", "in_progress"]:
            with self.subTest(status=status):
                outputs, log = self.gate_log(
                    runs=[self.run_record(status=status, conclusion=None)],
                    version="0.7.5", FAKE_MAIN_SHA="b" * 40,
                )
                self.assertEqual(outputs, "base-advanced=true\nshould-release=false")
                self.assertNotIn("::error::", log)

    def test_main_advance_leaves_a_failed_merged_version_to_the_current_head(self):
        for overrides in [{"FAKE_CONCLUSION": "failure"}, {"TRIGGER_CONCLUSION": "cancelled"}]:
            with self.subTest(overrides=overrides):
                outputs, log = self.gate_log(version="0.7.5", FAKE_MAIN_SHA="b" * 40, **overrides)
                self.assertEqual(outputs, "base-advanced=true\nshould-release=false")
                self.assertIn("::warning::Version 0.7.5 was merged but not tagged", log)

    def test_main_advance_reports_a_failed_merged_version_that_current_main_never_checks(self):
        # A docs-only commit on main can skip a required workflow with a path filter.
        for overrides in [
            {"FAKE_SKIPPED_ON_MAIN": "CI"},
            {"FAKE_SKIPPED_ON_MAIN": "Security"},
            {"REQUIRED_WORKFLOWS": ""},
        ]:
            with self.subTest(overrides=overrides):
                outputs, log = self.gate_log(
                    version="0.7.5", FAKE_MAIN_SHA="b" * 40, TRIGGER_CONCLUSION="failure", expected_returncode=1, **overrides
                )
                self.assertEqual(outputs, "base-advanced=true\nshould-release=false")
                self.assertIn("::error::Version 0.7.5 is merged but not tagged.", log)

    def test_main_advance_ignores_a_version_that_no_release_pull_request_left_behind(self):
        for overrides in [
            {"version": "0.7.5", "CREATE_PR": "false"},
            {"version": "0.7.5", "FAKE_TAGS": "v0.7.4 v0.7.5"},
            {"version": "0.7.5", "FAKE_TAGS": "v0.8.0"},
            {"version": "0.7.4"},
        ]:
            with self.subTest(overrides=overrides):
                self.assertEqual(self.gate(FAKE_MAIN_SHA="b" * 40, **overrides), "should-release=false")

    def test_a_tag_prefix_that_looks_like_an_option_is_still_the_prefix(self):
        for prefix in ["-v", "--repo"]:
            for tags, outputs in [
                (f"{prefix}0.7.4", "base-advanced=true\nshould-release=true"),
                (f"{prefix}0.7.4 {prefix}0.7.5", "should-release=false"),
            ]:
                with self.subTest(tags=tags):
                    self.assertEqual(
                        self.gate(version="0.7.5", FAKE_MAIN_SHA="b" * 40, TAG_PREFIX=prefix, FAKE_TAGS=tags), outputs
                    )

    def test_unreadable_tags_fail_the_gate_instead_of_dropping_the_version(self):
        self.assertEqual(
            self.gate(version="0.7.5", FAKE_MAIN_SHA="b" * 40, FAKE_TAGS="unreadable", expected_returncode=1), ""
        )

    def test_an_unreadable_manifest_fails_the_gate_instead_of_dropping_the_version(self):
        for version in ["next", '0.7.5" is not closed']:
            with self.subTest(version=version):
                self.assertEqual(self.gate(version=version, FAKE_MAIN_SHA="b" * 40, expected_returncode=1), "")
                self.assertEqual(
                    self.gate(version=version, FAKE_CONCLUSION="failure", expected_returncode=1),
                    "should-release=false",
                )

    def test_failed_check_on_an_untagged_merged_version_is_not_a_green_run(self):
        for overrides in [
            {"FAKE_CONCLUSION": "failure"},
            {"FAKE_CONCLUSION": "cancelled"},
            {"TRIGGER_CONCLUSION": "failure"},
            {"TRIGGER_CONCLUSION": "cancelled"},
        ]:
            with self.subTest(overrides=overrides):
                outputs, log = self.gate_log(version="0.7.5", expected_returncode=1, **overrides)
                self.assertEqual(outputs, "should-release=false")
                self.assertIn("::error::Version 0.7.5 is merged but not tagged.", log)

    def test_an_unfinished_check_does_not_hide_one_that_failed(self):
        running = [self.run_record(status="in_progress", conclusion=None)]
        for conclusion in ["failure", "cancelled"]:
            ended = [self.run_record(conclusion=conclusion)]
            for name, ci, security in [("Security", running, ended), ("CI", ended, running)]:
                with self.subTest(conclusion=conclusion, ended=name):
                    checks = {"runs": ci, "FAKE_SECURITY_RUNS_JSON": json.dumps(security)}
                    outputs, log = self.gate_log(version="0.7.5", expected_returncode=1, **checks)
                    self.assertEqual(outputs, "should-release=false")
                    self.assertIn(f"Required workflow '{name}' did not succeed", log)
                    self.assertEqual(self.gate(**checks), "should-release=false")

    def test_unfinished_check_on_an_untagged_merged_version_only_waits(self):
        for runs in [[], [self.run_record(status="in_progress", conclusion=None)]]:
            with self.subTest(runs=runs):
                self.assertEqual(self.gate(runs=runs, version="0.7.5"), "should-release=false")

    def test_failed_trigger_without_a_pending_version_stays_a_quiet_skip(self):
        for conclusion in ["failure", "cancelled"]:
            with self.subTest(conclusion=conclusion):
                outputs, log = self.gate_log(TRIGGER_CONCLUSION=conclusion)
                self.assertEqual(outputs, "should-release=false")
                self.assertNotIn("::", log)

    def test_successful_current_main_push_can_release(self):
        self.assertEqual(self.gate(), "should-release=true")

    def test_pr_run_cannot_substitute_for_main_push(self):
        self.assertEqual(
            self.gate(TRIGGER_EVENT="pull_request"), "should-release=false"
        )

    def test_other_branch_cannot_release(self):
        self.assertEqual(self.gate(TRIGGER_BRANCH="feature"), "should-release=false")

    def test_fork_main_cannot_release(self):
        self.assertEqual(
            self.gate(TRIGGER_REPOSITORY="someone/fork"), "should-release=false"
        )

    def test_main_advance_stops_stale_release(self):
        self.assertEqual(self.gate(FAKE_MAIN_SHA="b" * 40), "should-release=false")

    def test_queued_manual_request_fails_instead_of_reporting_a_successful_skip(self):
        self.gate(
            EVENT_NAME="workflow_dispatch",
            FAKE_MAIN_SHA="b" * 40,
            expected_returncode=1,
        )

    def test_missing_or_failed_required_push_run_blocks_release(self):
        for conclusion in ["", "failure", "cancelled"]:
            with self.subTest(conclusion=conclusion):
                self.assertEqual(
                    self.gate(FAKE_CONCLUSION=conclusion), "should-release=false"
                )

    def test_manual_dispatch_from_feature_branch_is_refused(self):
        self.assertEqual(
            self.gate(
                EVENT_NAME="workflow_dispatch",
                CURRENT_REF="refs/heads/feature",
                expected_returncode=1,
            ),
            "",
        )

    def test_manual_request_reports_failure_when_required_checks_do_not_pass(self):
        self.assertEqual(
            self.gate(
                EVENT_NAME="workflow_dispatch",
                FAKE_CONCLUSION="failure",
                expected_returncode=1,
            ),
            "should-release=false",
        )

    def test_pr_target_event_cannot_publish_even_from_main_ref(self):
        self.assertEqual(
            self.gate(EVENT_NAME="pull_request_target"), "should-release=false"
        )

    def test_feature_manual_dry_run_accepts_exact_commit_manual_ci(self):
        self.assertEqual(
            self.gate(
                runs=[self.run_record(event="workflow_dispatch", headBranch="feature")],
                EVENT_NAME="workflow_dispatch",
                CURRENT_REF="refs/heads/feature",
                DRY_RUN="true",
                FAKE_MAIN_SHA="b" * 40,
            ),
            "should-release=true",
        )

    def test_pr_dry_run_gates_on_actual_head_but_preserves_merge_revision(self):
        head = "b" * 40
        self.assertEqual(
            self.gate(
                runs=[
                    self.run_record(
                        event="pull_request", headSha=head, headBranch="feature"
                    )
                ],
                EVENT_NAME="pull_request",
                CURRENT_REF="refs/pull/123/merge",
                PR_HEAD_SHA=head,
                DRY_RUN="true",
                FAKE_MAIN_SHA="c" * 40,
            ),
            "should-release=true",
        )

    def test_other_commit_cannot_satisfy_dry_run_requirements(self):
        self.assertEqual(
            self.gate(runs=[self.run_record(headSha="b" * 40)], DRY_RUN="true"),
            "should-release=false",
        )

    def test_pr_ci_cannot_satisfy_a_write_gate(self):
        self.assertEqual(
            self.gate(runs=[self.run_record(event="pull_request")]),
            "should-release=false",
        )

    def test_feature_push_ci_cannot_satisfy_a_write_gate(self):
        self.assertEqual(
            self.gate(runs=[self.run_record(headBranch="feature")]),
            "should-release=false",
        )

    def test_latest_eligible_failed_or_pending_attempt_blocks_older_success(self):
        success = self.run_record(
            databaseId=2,
            createdAt="2026-11-12T14:00:00Z",
            updatedAt="2026-11-12T14:00:00Z",
        )
        for dry_run in ["true", "false"]:
            for status, conclusion in [
                ("completed", "failure"),
                ("in_progress", None),
                ("queued", None),
            ]:
                with self.subTest(dry_run=dry_run, status=status):
                    # This older run was rerun after the newer successful run;
                    # list order and creation order cannot decide the gate.
                    latest = self.run_record(
                        status=status,
                        conclusion=conclusion,
                        attempt=2,
                        startedAt="2026-11-12T16:00:00Z",
                        updatedAt="2026-11-12T16:00:00Z",
                    )
                    self.assertEqual(
                        self.gate(runs=[latest, success], DRY_RUN=dry_run),
                        "should-release=false",
                    )

    def test_late_older_completion_cannot_mask_newer_pending_or_failed_run(self):
        older = self.run_record(
            startedAt="2026-11-12T15:00:00Z",
            updatedAt="2026-11-12T18:00:00Z",
        )
        for status, conclusion in [("queued", None), ("completed", "failure")]:
            newer = self.run_record(
                databaseId=2,
                createdAt="2026-11-12T14:00:00Z",
                startedAt="2026-11-12T14:00:00Z",
                updatedAt="2026-11-12T14:00:00Z",
                status=status,
                conclusion=conclusion,
            )
            for dry_run in ["true", "false"]:
                with self.subTest(status=status, dry_run=dry_run):
                    self.assertEqual(
                        self.gate(runs=[newer, older], DRY_RUN=dry_run),
                        "should-release=false",
                    )

    def test_late_older_failure_does_not_mask_newer_completed_success(self):
        older = self.run_record(conclusion="failure", updatedAt="2026-11-12T18:00:00Z")
        newer = self.run_record(databaseId=2, createdAt="2026-11-12T14:00:00Z")
        self.assertEqual(self.gate(runs=[older, newer]), "should-release=true")

    def test_any_inflight_attempt_blocks_until_its_outcome_is_known(self):
        newer = self.run_record(databaseId=2, createdAt="2026-11-12T14:00:00Z")
        for attempt in [1, 2]:
            older = self.run_record(status="queued", conclusion=None, attempt=attempt)
            with self.subTest(attempt=attempt):
                self.assertEqual(self.gate(runs=[older, newer]), "should-release=false")

    def test_completed_rerun_is_ordered_by_its_new_start_not_old_creation(self):
        rerun = self.run_record(attempt=2, startedAt="2026-11-12T16:00:00Z")
        newer_run = self.run_record(
            databaseId=2,
            conclusion="failure",
            createdAt="2026-11-12T14:00:00Z",
            updatedAt="2026-11-12T18:00:00Z",
        )
        self.assertEqual(self.gate(runs=[newer_run, rerun]), "should-release=true")

    def test_ambiguous_latest_timestamp_requires_every_tied_attempt_to_succeed(self):
        success = self.run_record(databaseId=2)
        for conclusion, expected in [("failure", "false"), ("success", "true")]:
            other = self.run_record(conclusion=conclusion)
            with self.subTest(conclusion=conclusion):
                self.assertEqual(
                    self.gate(runs=[other, success]), f"should-release={expected}"
                )

    def test_missing_or_invalid_attempt_time_fails_closed(self):
        for changes in [
            {"attempt": None},
            {"attempt": 0},
            {"attempt": 1.5},
            {"createdAt": "invalid"},
            {"attempt": 2, "startedAt": None},
            {"attempt": 2, "startedAt": "2026-11-12T11:00:00Z"},
        ]:
            with self.subTest(changes=changes):
                self.assertEqual(
                    self.gate(runs=[self.run_record(**changes)]),
                    "should-release=false",
                )

    def test_missing_required_history_blocks_dry_run(self):
        self.assertEqual(self.gate(runs=[], DRY_RUN="true"), "should-release=false")

    def test_potentially_truncated_history_fails_closed(self):
        self.assertEqual(
            self.gate(runs=[self.run_record(databaseId=index) for index in range(100)]),
            "should-release=false",
        )

    def test_manual_release_fails_when_required_history_could_be_truncated(self):
        runs = [self.run_record(databaseId=index) for index in range(100)]
        self.assertEqual(
            self.gate(runs=runs, EVENT_NAME="workflow_dispatch", expected_returncode=1),
            "should-release=false",
        )
        self.assertEqual(
            self.gate(runs=runs, EVENT_NAME="workflow_dispatch", DRY_RUN="true"),
            "should-release=false",
        )

    def test_read_only_pr_dry_run_can_compute_its_version(self):
        self.assertEqual(
            self.gate(
                EVENT_NAME="pull_request",
                CURRENT_REF="refs/pull/123/merge",
                DRY_RUN="true",
                REQUIRED_WORKFLOWS="",
                FAKE_MAIN_SHA="b" * 40,
            ),
            "should-release=true",
        )

    def runtime_capability(
        self, help_text, immutable=True, draft_release=False, pre_v1_breaking_minor=False,
        release_on_dependency_change=False, base_advanced=False, changelog_file="",
    ):
        source = WORKFLOW.read_text(encoding="utf-8")
        step = source.split(
            "      - name: Verify validated-head runtime capability\n", 1
        )[1]
        script = step.split("        run: |\n", 1)[1].split("\n      #", 1)[0]
        script = "\n".join(line[10:] for line in script.splitlines())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            runtime = root / "runtime"
            runtime.mkdir()
            image = "ghcr.io/threatflux/github_actions:0.7.9"
            if immutable:
                image += "@sha256:" + "a" * 64
            (runtime / "Dockerfile").write_text(
                "FROM " + image + "\n", encoding="utf-8"
            )
            docker = root / "docker"
            docker.write_text(
                '#!/usr/bin/env bash\necho "$FAKE_HELP"\n', encoding="utf-8"
            )
            docker.chmod(0o755)
            env = dict(
                os.environ,
                ACTION_ROOT=str(root),
                FAKE_HELP=help_text,
                DRAFT_RELEASE=str(draft_release).lower(),
                PRE_V1_BREAKING_MINOR=str(pre_v1_breaking_minor).lower(),
                RELEASE_ON_DEPENDENCY_CHANGE=str(release_on_dependency_change).lower(),
                BASE_ADVANCED="true" if base_advanced else "",
                CHANGELOG_FILE=changelog_file,
                PATH=str(root) + os.pathsep + os.environ["PATH"],
            )
            return run_gate_script(script, env)

    def test_older_runtime_cannot_silently_ignore_expected_head(self):
        result = self.runtime_capability("Options: --bump --phase --dry-run")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot enforce expected-head", result.stderr)

    def test_guard_capable_immutable_runtime_is_accepted(self):
        result = self.runtime_capability("Options: --expected-head <EXPECTED_HEAD>")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_draft_request_refuses_an_older_runtime_before_writes(self):
        result = self.runtime_capability("Options: --expected-head", draft_release=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot enforce draft-release", result.stderr)

    def test_draft_capable_runtime_preserves_the_validated_head_guard(self):
        result = self.runtime_capability(
            "Options: --expected-head --draft-release", draft_release=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        missing_head = self.runtime_capability("--draft-release", draft_release=True)
        self.assertNotEqual(missing_head.returncode, 0)
        self.assertIn("cannot enforce expected-head", missing_head.stderr)

    def test_pre_v1_policy_requires_a_runtime_that_enforces_it(self):
        result = self.runtime_capability("--expected-head", pre_v1_breaking_minor=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not support pre-v1-breaking-minor", result.stderr)
        supported = self.runtime_capability(
            "--expected-head --pre-v1-breaking-minor", pre_v1_breaking_minor=True
        )
        self.assertEqual(supported.returncode, 0, supported.stderr)

    def test_dependency_releases_require_a_pull_request(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        step = source.split("      - name: Require a reviewed release for dependency changes\n", 1)[1]
        self.assertTrue(step.startswith("        if: inputs.release-on-dependency-change && !inputs.create-pr\n"))
        self.assertIn("exit 1", step.split("      - name:", 1)[0])

    def test_dependency_releases_require_a_runtime_that_supports_a_minimum(self):
        result = self.runtime_capability("--expected-head", release_on_dependency_change=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("does not support release-on-dependency-change", result.stderr)
        supported = self.runtime_capability(
            "--expected-head --minimum-bump", release_on_dependency_change=True
        )
        self.assertEqual(supported.returncode, 0, supported.stderr)

    def test_tagging_behind_main_requires_a_runtime_that_supports_it(self):
        result = self.runtime_capability("--expected-head", base_advanced=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot tag a merged release after main advanced", result.stderr)
        supported = self.runtime_capability("--expected-head --allow-advanced-base", base_advanced=True)
        self.assertEqual(supported.returncode, 0, supported.stderr)

    def test_dating_the_changelog_requires_a_runtime_that_supports_it(self):
        result = self.runtime_capability("--expected-head", changelog_file="CHANGELOG.md")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cannot date the changelog", result.stderr)
        supported = self.runtime_capability("--expected-head --changelog-file", changelog_file="CHANGELOG.md")
        self.assertEqual(supported.returncode, 0, supported.stderr)

    def test_runtime_capability_check_refuses_a_mutable_image(self):
        result = self.runtime_capability("--expected-head", immutable=False)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("immutable GHCR runtime pin", result.stderr)

    def test_release_action_binds_writes_but_keeps_pr_dry_run_preview(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        release = source.split("      - name: Release\n", 1)[1].split(
            "      - name:", 1
        )[0]
        preview = source.split("\n  preview:\n", 1)[1].split("\n  release:\n", 1)[0]
        # Replay the real gate above and bind it to the actual job wiring:
        # previews have no App token or secret reference, and the write job
        # always passes the exact current-main SHA validated by the gate.
        self.assertIn(
            "expected-head: ${{ needs.check.outputs.target-sha }}",
            release,
        )
        self.assertIn(
            "allow-advanced-base: ${{ inputs.create-pr && github.event_name != 'workflow_dispatch' }}", release
        )
        self.assertNotIn("allow-advanced-base", preview)
        # Previews hold only manifests and lockfiles, so there is no changelog to date.
        self.assertIn("changelog-file: ${{ inputs.changelog-file }}", release)
        self.assertNotIn("changelog-file", preview)
        self.assertIn("dry-run: false", release)
        self.assertIn("draft-release: ${{ inputs.draft-release }}", release)
        self.assertIn(
            "if: ${{ !inputs.dry-run && needs.check.outputs.should-release == 'true' }}",
            source,
        )
        self.assertIn("expected-head: ''", preview)
        self.assertIn("dry-run: true", preview)
        self.assertIn("draft-release: ${{ inputs.draft-release }}", preview)
        for job in (release, preview):
            self.assertIn("pre-v1-breaking-minor: ${{ inputs.pre-v1-breaking-minor }}", job)
            # The dependency minimum never replaces the caller's bump, so the
            # release tool still reads the open proposal when it publishes.
            self.assertIn("bump: ${{ inputs.bump }}", job)
            self.assertIn("minimum-bump: ${{ needs.check.outputs.minimum-bump }}", job)
        self.assertIn("token: ${{ github.token }}", preview)
        self.assertNotIn("secrets.", preview)
        self.assertNotIn(": write", preview)
        self.assertNotIn("github-app-token", preview)
        self.assertIn("Show the downstream dispatch plan (dry run)", preview)
        self.assertIn("dispatch_release_workflows.py --plan-only", preview)
        self.assertNotIn("gh workflow run", preview)
        self.assertIn("GH_TOKEN: ${{ github.token }}", preview)
        for permission in ["actions", "contents", "pull-requests"]:
            self.assertIn(f"{permission}: read", preview)
        self.assertIn("ref: ${{ needs.check.outputs.target-sha }}", source)
        self.assertEqual(
            self.gate(
                EVENT_NAME="pull_request",
                CURRENT_REF="refs/pull/123/merge",
                DRY_RUN="true",
                REQUIRED_WORKFLOWS="",
                FAKE_MAIN_SHA="b" * 40,
            ),
            "should-release=true",
        )

    def test_preview_never_checks_out_or_executes_candidate_code(self):
        source = WORKFLOW.read_text(encoding="utf-8")
        preview = source.split("\n  preview:\n", 1)[1].split("\n  release:\n", 1)[0]
        trusted_checkout, candidate_data = preview.split(
            "      - name: Fetch preview manifests and locks as data\n", 1
        )
        self.assertIn("ref: ${{ job.workflow_sha }}", trusted_checkout)
        self.assertNotIn("path: .release-action", trusted_checkout)
        self.assertNotIn("actions/checkout@", candidate_data)
        self.assertIn(
            "TARGET_SHA: ${{ needs.check.outputs.target-sha }}", candidate_data
        )
        self.assertIn("python3 scripts/fetch_release_preview.py", candidate_data)
        self.assertIn('--sha "$TARGET_SHA" --output .preview-target', candidate_data)
        self.assertIn("uses: ./\n", candidate_data)
        self.assertIn("repo: .preview-target", candidate_data)
        self.assertNotIn("uses: ./.preview-target", candidate_data)
        self.assertNotIn("python3 .preview-target/", candidate_data)

"""Exercise sequential Rust upgrades while retaining compatibility identities."""

import copy
import json
import unittest
from pathlib import Path

from fixtures import CI, policy, target, upgraded
from adapters import (
    ACTION_PIN,
    EARLY_SHELL,
    REVIEWED_SHELLS,
    patch_file,
    render,
    validate_file,
)
from api import PolicyError
from control import select_repositories, validate_policy

TRIMMED_ASSERTIONS = {
    ("ThreatFlux/file-scanner", "Dockerfile"),
    ("ThreatFlux/threatflux-unifi-sdk", "Dockerfile"),
    ("ThreatFlux/github_actions", "Dockerfile"),
    ("ThreatFlux/ollama_rust_sdk", "Dockerfile"),
    ("ThreatFlux/openai_rust_sdk", "Dockerfile"),
    ("ThreatFlux/rust-cicd-template", "Dockerfile"),
    ("ThreatFlux/rust-cicd-template", "Dockerfile.debian"),
    ("ThreatFlux/vertex_rust_sdk", "Dockerfile"),
    ("ThreatFlux/virustotal-rs", "Dockerfile"),
    ("ThreatFlux/yrlint", "Dockerfile"),
}


class AdapterTests(unittest.TestCase):
    def test_real_from_contexts_accept_only_reviewed_optional_early_shells(self):
        catalog = json.loads(
            Path(__file__).resolve().parents[1].joinpath("policy.json").read_text()
        )
        contexts = [
            adapter
            for repository in catalog["repositories"]
            for file in repository["files"]
            for adapter in file["adapters"]
            if EARLY_SHELL in adapter["template"]
        ]
        self.assertEqual(len(contexts), 20)
        self.assertTrue(any("AS builder" in a["template"] for a in contexts))
        self.assertTrue(any("ENV RUST_VERSION" in a["template"] for a in contexts))
        self.assertTrue(any("AS " not in a["template"] for a in contexts))
        config = upgraded()
        old_state = config["accepted_states"][0]

        def concrete(template, value):
            text = template.replace("@@RUST_VALUE@@", value)
            text = text.replace("@@RUST_plain@@", old_state["stable"]["version"])
            for variant, image in old_state["images"].items():
                text = text.replace(f"@@IMAGE_{variant}@@", image["reference"])
            return text

        for adapter in contexts:
            kind = adapter["kind"]
            if kind.startswith("image:"):
                variant = kind.split(":", 1)[1]
                old = old_state["images"][variant]["reference"]
                new = config["target"]["images"][variant]["reference"]
            else:
                old = render(old_state["stable"]["version"], kind)
                new = render(config["target"]["stable"]["version"], kind)
            for shell in ["", *REVIEWED_SHELLS]:
                template = adapter["template"].replace(EARLY_SHELL, shell)
                original = concrete(template, old)
                expected = concrete(template, new)
                with self.subTest(template=adapter["template"], shell=shell):
                    self.assertEqual(patch_file(original, [adapter], config), expected)
                    with self.assertRaises(PolicyError):
                        patch_file(original + original, [adapter], config)
                    with self.assertRaises(PolicyError):
                        patch_file(
                            original.replace("FROM ", "FROM --unexpected=stage ", 1),
                            [adapter],
                            config,
                        )
            for shell in [
                'SHELL ["/bin/sh", "-c"]\n\n',
                REVIEWED_SHELLS[0] + REVIEWED_SHELLS[0],
            ]:
                original = concrete(
                    adapter["template"].replace(EARLY_SHELL, shell), old
                )
                with self.subTest(shell=shell), self.assertRaises(PolicyError):
                    patch_file(original, [adapter], config)

    def test_all_real_compiler_assertions_ignore_independent_product_arg_versions(self):
        catalog = json.loads(
            Path(__file__).resolve().parents[1].joinpath("policy.json").read_text()
        )
        assertions = [
            adapter
            for repository in catalog["repositories"]
            for file in repository["files"]
            for adapter in file["adapters"]
            if (repository["repository"], file["path"]) in TRIMMED_ASSERTIONS
            and "rustfmt" in adapter["template"]
            and any(
                anchor in adapter["template"]
                for anchor in [
                    "'^rustc @@RUST_VALUE@@ '",
                    "= @@RUST_VALUE@@\n",
                    '= "@@RUST_VALUE@@"\n',
                ]
            )
        ]
        self.assertEqual(len(assertions), 10)
        suffix = "\nARG VERSION=9.8.7\nARG BUILD_DATE=2026-11-13\n"
        for adapter in assertions:
            context = adapter["template"].replace("@@RUST_plain@@", "1.100.0")
            self.assertNotIn("ARG VERSION", context)
            original = (
                context.replace("@@RUST_VALUE@@", render("1.100.0", adapter["kind"]))
                + suffix
            )
            expected = (
                context.replace("@@RUST_VALUE@@", render("1.101.0", adapter["kind"]))
                + suffix
            )
            with self.subTest(template=adapter["template"]):
                self.assertEqual(patch_file(original, [adapter], upgraded()), expected)
                with self.assertRaises(PolicyError):
                    patch_file(
                        original.replace("rustfmt", "unexpected-component"),
                        [adapter],
                        upgraded(),
                    )
                shell = REVIEWED_SHELLS[0]
                for before, after in [("", shell), (shell, "")]:
                    self.assertEqual(
                        patch_file(before + original + after, [adapter], upgraded()),
                        before + expected + after,
                    )

    def test_action_pin_moves_do_not_stop_the_compiler_selector_beside_them(self):
        adapter = {
            "kind": "plain",
            "count": 1,
            "template": f"      - uses: dtolnay/rust-toolchain@{ACTION_PIN}\n"
            "        with:\n          toolchain: @@RUST_VALUE@@\n",
        }
        layout = (
            "      - uses: dtolnay/rust-toolchain@{}\n"
            "        with:\n          toolchain: {}\n"
        )
        for pin in [
            "6" * 40 + " # v1",
            "d" * 40 + "  # v1",
            "d" * 40 + " # pinned master commit",
            "d" * 40,
        ]:
            with self.subTest(pin=pin):
                self.assertEqual(
                    patch_file(layout.format(pin, "1.100.0"), [adapter], upgraded()),
                    layout.format(pin, "1.101.0"),
                )
        for pin in ["v1", "stable", "d" * 39, "d" * 41, "D" * 40, "d" * 40 + " v1"]:
            with self.subTest(pin=pin), self.assertRaises(PolicyError):
                patch_file(layout.format(pin, "1.100.0"), [adapter], upgraded())
        other = layout.format("d" * 40, "1.100.0").replace("dtolnay", "someone")
        with self.assertRaises(PolicyError):
            patch_file(other, [adapter], upgraded())

    def matrix_selector(self):
        """The reviewed openai_rust_sdk selector and a workflow that holds it."""
        catalog = json.loads(
            Path(__file__).resolve().parents[1].joinpath("policy.json").read_text()
        )
        adapters = [
            adapter
            for repository in catalog["repositories"]
            if repository["repository"] == "ThreatFlux/openai_rust_sdk"
            for file in repository["files"]
            if file["path"] == ".github/workflows/ci.yml"
            for adapter in file["adapters"]
            if "matrix.rust == 'stable'" in adapter["template"]
        ]
        self.assertEqual(len(adapters), 1)
        line = (
            "      RUSTUP_TOOLCHAIN: ${{ matrix.rust == 'stable' && '1.100.0' || "
            "matrix.rust == 'nightly' && 'nightly-2026-12-28' || matrix.rust }}\n"
        )
        workflow = (
            "jobs:\n  test:\n    env:\n      # Nightly is pinned.\n"
            + line
            + "    steps: []\n"
        )
        return adapters, line, workflow

    def test_matrix_selector_moves_with_or_without_comments_above_it(self):
        adapters, _, workflow = self.matrix_selector()
        comment = "      # Nightly is pinned.\n"
        for comments in ["", comment, comment * 2]:
            layout = workflow.replace(comment, comments)
            with self.subTest(comments=comments):
                self.assertEqual(
                    patch_file(layout, adapters, upgraded()),
                    layout.replace("1.100.0", "1.101.0"),
                )

    def test_matrix_selector_checks_everything_but_the_nightly_date(self):
        adapters, _, workflow = self.matrix_selector()
        nightly = "matrix.rust == 'nightly' && 'nightly-2026-12-28' || "
        fallback = "|| matrix.rust }}"
        self.assertIn(nightly, workflow)
        self.assertIn(fallback, workflow)
        for moved in [nightly.replace("12-28", "12-31"), ""]:
            layout = workflow.replace(nightly, moved)
            with self.subTest(nightly=moved):
                self.assertEqual(
                    patch_file(layout, adapters, upgraded()),
                    layout.replace("1.100.0", "1.101.0"),
                )
        for layout in [
            workflow.replace(fallback, "|| '1.100.0' }}"),
            workflow.replace(fallback, "|| 'stable' }}"),
            workflow.replace(fallback, fallback + "-extra"),
            workflow.replace("nightly-2026-12-28", "1.99.0"),
            workflow.replace("matrix.rust == 'nightly'", "matrix.rust == 'beta'"),
        ]:
            with self.subTest(layout=layout), self.assertRaises(PolicyError):
                patch_file(layout, adapters, upgraded())

    def test_matrix_selector_outside_the_job_environment_stops_the_plan(self):
        adapters, line, workflow = self.matrix_selector()
        text = workflow.replace("    env:\n", "    name: |\n")
        nested = workflow.replace("    env:\n", "    env:\n      OTHER: |\n")
        for layout in [text, nested, workflow.replace("    env:\n", "")]:
            self.assertIn(line, layout)
            with self.subTest(layout=layout), self.assertRaises(PolicyError):
                patch_file(layout, adapters, upgraded())

    def test_commented_out_matrix_selector_stops_the_plan(self):
        adapters, line, workflow = self.matrix_selector()
        for commented in ["#" + line, "# " + line, "      #" + line, "x" + line]:
            with self.subTest(line=commented), self.assertRaises(PolicyError):
                patch_file(workflow.replace(line, commented), adapters, upgraded())

    def test_reviewed_templates_never_name_a_literal_action_pin(self):
        catalog = json.loads(
            Path(__file__).resolve().parents[1].joinpath("policy.json").read_text()
        )
        for repository in catalog["repositories"]:
            for file in repository["files"]:
                for adapter in file["adapters"]:
                    with self.subTest(repository["repository"], path=file["path"]):
                        self.assertNotRegex(adapter["template"], r"@[0-9a-f]{40}\b")

    def test_same_number_msrv_beta_nightly_and_cargo_floor_stay_unchanged(self):
        config = upgraded()
        adapters = config["repositories"][0]["files"][0]["adapters"]
        result = patch_file(CI, adapters, config)
        self.assertIn(
            "  stable:\n    steps:\n      - name: Install Rust\n        toolchain: 1.101.0",
            result,
        )
        self.assertIn(
            "  msrv:\n    steps:\n      - name: Install Rust\n        toolchain: 1.100.0",
            result,
        )
        self.assertIn("rust: [beta, nightly, '1.97.1']", result)
        with self.assertRaises(PolicyError):
            validate_file("Cargo.toml")

    def test_sequential_upgrades_use_same_reviewed_context_then_are_idempotent(self):
        config = upgraded()
        adapters = config["repositories"][0]["files"][0]["adapters"]
        first = patch_file(CI, adapters, config)
        self.assertEqual(first, patch_file(first, adapters, config))
        config["accepted_states"].append(config["target"])
        config["target"] = target("1.102.0")
        second = patch_file(first, adapters, config)
        self.assertIn("toolchain: 1.102.0", second)
        self.assertIn("toolchain: 1.100.0", second)
        self.assertEqual(second, patch_file(second, adapters, config))

    def test_coupled_image_and_compiler_slots_change_from_same_original_bytes(self):
        config = upgraded()
        old = config["accepted_states"][0]["images"]["alpine3.24"]["reference"]
        image = {
            "kind": "image:alpine3.24",
            "count": 1,
            "template": "FROM @@RUST_VALUE@@ AS builder\nENV RUST_VERSION=@@RUST_plain@@\n",
        }
        version = {
            "kind": "plain",
            "count": 1,
            "template": "FROM @@IMAGE_alpine3.24@@ AS builder\nENV RUST_VERSION=@@RUST_VALUE@@\n",
        }
        original = f"FROM {old} AS builder\nENV RUST_VERSION=1.100.0\n"
        result = patch_file(original, [image, version], config)
        self.assertEqual(
            result,
            f"FROM {config['target']['images']['alpine3.24']['reference']} AS builder\nENV RUST_VERSION=1.101.0\n",
        )

    def test_unknown_or_duplicate_context_fails_closed(self):
        config = upgraded()
        adapters = config["repositories"][0]["files"][0]["adapters"]
        for text in [
            CI.replace("Install Rust", "Different layout"),
            CI.replace("toolchain: 1.100.0", "toolchain: 1.103.0"),
            CI.replace(
                "      - run: rustc --version",
                "      - run: rustc --version\n      - name: Install Rust\n        toolchain: 1.100.0\n      - run: rustc --version",
                1,
            ),
        ]:
            with self.subTest(text=text), self.assertRaises(PolicyError):
                patch_file(text, adapters, config)

    def test_regex_compiler_assertion_renders_dots_without_touching_other_text(self):
        config = upgraded()
        for style, old, new in [
            ("escaped", r"1\.100\.0", r"1\.101\.0"),
            ("bracketed", "1[.]100[.]0", "1[.]101[.]0"),
        ]:
            adapter = {
                "kind": style,
                "count": 1,
                "template": "grep '^rustc @@RUST_VALUE@@ '\n",
            }
            self.assertEqual(
                patch_file(f"grep '^rustc {old} '\n", [adapter], config),
                f"grep '^rustc {new} '\n",
            )

    def test_fixture_vendor_legacy_and_lock_paths_are_not_manageable(self):
        for path in [
            "tests/msrv/rust-toolchain.toml",
            "vendor/Dockerfile",
            "fuzz/Makefile",
            "legacy/Dockerfile",
            "fixtures/ci.yml",
            "Cargo.lock",
            "../Dockerfile",
            "/Dockerfile",
            "a\\Dockerfile",
        ]:
            with self.subTest(path=path), self.assertRaises(PolicyError):
                validate_file(path)

    def test_unknown_subset_and_other_organizations_are_default_denied(self):
        config = policy()
        for organization, subset in [("Elsewhere", ""), ("ThreatFlux", "unlisted")]:
            with self.assertRaises(PolicyError):
                select_repositories(config, organization, subset)
        self.assertEqual(len(select_repositories(config, "ThreatFlux", "example")), 1)

    def test_duplicate_ids_or_nonboolean_activation_fail_closed(self):
        config = policy()
        config["repositories"].append(copy.deepcopy(config["repositories"][0]))
        with self.assertRaises(PolicyError):
            validate_policy(config)
        config = policy()
        config["writes_enabled"] = "false"
        with self.assertRaises(PolicyError):
            validate_policy(config)

    def test_downgrade_is_rejected(self):
        config = upgraded("1.99.0")
        with self.assertRaises(PolicyError):
            patch_file(CI, config["repositories"][0]["files"][0]["adapters"], config)

#!/usr/bin/env python3
"""Tests for scripts/check-guard-parity.py.

Run: python3 -B scripts/test_check_guard_parity.py
"""

from __future__ import annotations

import importlib.util
import pathlib
import sys
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "check-guard-parity.py"
REPO_ROOT = SCRIPT.parent.parent

_SPEC = importlib.util.spec_from_file_location("check_guard_parity", SCRIPT)
assert _SPEC is not None and _SPEC.loader is not None
check_guard_parity = importlib.util.module_from_spec(_SPEC)
sys.modules["check_guard_parity"] = check_guard_parity
_SPEC.loader.exec_module(check_guard_parity)

MAKEFILE = (
    "CARGO ?= cargo\n"
    "\n"
    ".PHONY: check\n"
    "\n"
    "pins:\n"
    "\tpython3 scripts/check-pins.py --self-test\n"
    "\tpython3 scripts/check-pins.py\n"
    "\n"
    "tokens:\n"
    "\tpython3 scripts/check-tokens.py\n"
    "\n"
    "check: pins tokens\n"
    "\t$(CARGO) fmt --all -- --check\n"
)

WORKFLOW_FULL = (
    "      - run: python3 scripts/check-tokens.py\n"
    "      - run: make pins\n"
)


class ParseMakefileTest(unittest.TestCase):
    def test_prerequisites_and_recipes(self) -> None:
        targets, prereqs = check_guard_parity.parse_makefile(MAKEFILE)
        self.assertEqual(prereqs, ["pins", "tokens"])
        self.assertIn("\tpython3 scripts/check-pins.py --self-test", targets["pins"])

    def test_variable_assignments_are_not_targets(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        self.assertNotIn("CARGO", targets)
        self.assertNotIn(".PHONY", targets)

    def test_missing_check_target(self) -> None:
        _, prereqs = check_guard_parity.parse_makefile("fmt:\n\tcargo fmt\n")
        self.assertEqual(prereqs, [])


class ScriptExtractionTest(unittest.TestCase):
    def test_flags_are_stripped_from_script_names(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        per_target = check_guard_parity.scripts_by_target(targets)
        self.assertEqual(per_target["pins"], {"scripts/check-pins.py"})

    def test_make_check_scripts_maps_script_to_target(self) -> None:
        targets, prereqs = check_guard_parity.parse_makefile(MAKEFILE)
        found = check_guard_parity.make_check_scripts(targets, prereqs)
        self.assertEqual(
            found, {"scripts/check-pins.py": "pins", "scripts/check-tokens.py": "tokens"}
        )

    def test_ci_expands_make_targets(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        per_target = check_guard_parity.scripts_by_target(targets)
        found = check_guard_parity.ci_scripts(WORKFLOW_FULL, per_target)
        self.assertEqual(found, {"scripts/check-pins.py", "scripts/check-tokens.py"})

    def test_ci_ignores_unrelated_shell(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        per_target = check_guard_parity.scripts_by_target(targets)
        self.assertEqual(
            check_guard_parity.ci_scripts("      - run: echo make\n", per_target), set()
        )

    def test_commented_out_ci_step_is_ignored(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        per_target = check_guard_parity.scripts_by_target(targets)
        found = check_guard_parity.ci_scripts(
            "      # - run: python3 scripts/check-pins.py\n", per_target
        )
        self.assertEqual(found, set())

    def test_self_test_only_invocation_is_not_a_real_check(self) -> None:
        targets, _ = check_guard_parity.parse_makefile(MAKEFILE)
        per_target = check_guard_parity.scripts_by_target(targets)
        found = check_guard_parity.ci_scripts(
            "      - run: python3 scripts/check-pins.py --self-test\n", per_target
        )
        self.assertEqual(found, set())

    def test_commented_out_makefile_recipe_is_ignored(self) -> None:
        makefile = "check: guards\n\nguards:\n\t# python3 scripts/check-alpha.py\n"
        targets, _ = check_guard_parity.parse_makefile(makefile)
        self.assertEqual(check_guard_parity.scripts_by_target(targets)["guards"], set())


class LintTest(unittest.TestCase):
    def test_full_workflow_passes(self) -> None:
        self.assertEqual(check_guard_parity.lint(MAKEFILE, WORKFLOW_FULL), [])

    def test_guard_missing_from_ci_fails(self) -> None:
        failures = check_guard_parity.lint(
            MAKEFILE, "      - run: python3 scripts/check-tokens.py\n"
        )
        self.assertEqual(len(failures), 1)
        self.assertIn("scripts/check-pins.py", failures[0])
        self.assertIn("`pins`", failures[0])

    def test_make_check_without_guards_fails(self) -> None:
        failures = check_guard_parity.lint("check: fmt\n\nfmt:\n\tcargo fmt\n", WORKFLOW_FULL)
        self.assertTrue(failures)
        self.assertIn("no scripts/check-*.py guard", failures[0])

    def test_commented_out_invocation_fails(self) -> None:
        workflow = (
            "      # - run: python3 scripts/check-pins.py\n"
            "      - run: python3 scripts/check-tokens.py\n"
        )
        failures = check_guard_parity.lint(MAKEFILE, workflow)
        self.assertEqual(len(failures), 1)
        self.assertIn("scripts/check-pins.py", failures[0])

    def test_self_test_only_invocation_fails(self) -> None:
        workflow = (
            "      - run: python3 scripts/check-pins.py --self-test\n"
            "      - run: python3 scripts/check-tokens.py\n"
        )
        failures = check_guard_parity.lint(MAKEFILE, workflow)
        self.assertEqual(len(failures), 1)
        self.assertIn("scripts/check-pins.py", failures[0])

    def test_deleting_each_real_invocation_fails(self) -> None:
        for guard in ("scripts/check-pins.py", "scripts/check-tokens.py"):
            other = (
                "scripts/check-tokens.py"
                if guard == "scripts/check-pins.py"
                else "scripts/check-pins.py"
            )
            workflow = f"      - run: python3 {other}\n"
            failures = check_guard_parity.lint(MAKEFILE, workflow)
            self.assertEqual(len(failures), 1, guard)
            self.assertIn(guard, failures[0])

    def test_workflow_without_check_target_fails(self) -> None:
        self.assertTrue(check_guard_parity.lint("fmt:\n\tcargo fmt\n", WORKFLOW_FULL))

    def test_repository_is_in_parity(self) -> None:
        makefile = (REPO_ROOT / "Makefile").read_text(encoding="utf-8")
        workflow = (REPO_ROOT / check_guard_parity.WORKFLOW).read_text(encoding="utf-8")
        self.assertEqual(check_guard_parity.lint(makefile, workflow), [])


class SelfTestTest(unittest.TestCase):
    def test_self_test_exits_zero(self) -> None:
        self.assertEqual(check_guard_parity.self_test(), 0)


if __name__ == "__main__":
    unittest.main()

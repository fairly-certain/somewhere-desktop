#!/usr/bin/env python3
"""Tests for scripts/check-lint-scopes.py.

Run: python3 -B scripts/test_check_lint_scopes.py
"""

from __future__ import annotations

import importlib.util
import pathlib
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "check-lint-scopes.py"
REPO_ROOT = SCRIPT.parent.parent

_SPEC = importlib.util.spec_from_file_location("check_lint_scopes", SCRIPT)
assert _SPEC is not None and _SPEC.loader is not None
check_lint_scopes = importlib.util.module_from_spec(_SPEC)
sys.modules["check_lint_scopes"] = check_lint_scopes
_SPEC.loader.exec_module(check_lint_scopes)


def plant(
    root: pathlib.Path,
    *,
    rule: str = "planted-rule",
    globs: tuple[str, ...] = ("src/**/*.rs",),
    fixture: str | None = "planted-rule",
    rule_id: str | None = None,
) -> pathlib.Path:
    (root / "src" / "backend").mkdir(parents=True, exist_ok=True)
    (root / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
    (root / "src" / "backend" / "worker.rs").write_text("fn work() {}\n", encoding="utf-8")
    (root / "lint" / "ast-grep").mkdir(parents=True, exist_ok=True)
    (root / "lint" / "ast-grep-tests").mkdir(parents=True, exist_ok=True)
    files = "".join(f'  - "{glob}"\n' for glob in globs)
    (root / "lint" / "ast-grep" / f"{rule}.yml").write_text(
        f"id: {rule_id or rule}\n"
        "language: rust\n"
        "severity: error\n"
        'message: "planted"\n'
        f"files:\n{files}"
        "rule:\n"
        "  pattern: fn planted() {}\n",
        encoding="utf-8",
    )
    if fixture is not None:
        (root / "lint" / "ast-grep-tests" / f"{fixture}-test.yml").write_text(
            f"id: {fixture}\nvalid:\n  - |\n    fn other() {{}}\n", encoding="utf-8"
        )
    return root


class GlobToRegexTest(unittest.TestCase):
    def test_double_star_matches_zero_segments(self) -> None:
        matcher = check_lint_scopes.glob_to_regex("src/**/*.rs")
        self.assertTrue(matcher.match("src/main.rs"))
        self.assertTrue(matcher.match("src/backend/worker.rs"))
        self.assertFalse(matcher.match("tests/main.rs"))

    def test_single_star_stays_within_a_segment(self) -> None:
        matcher = check_lint_scopes.glob_to_regex("src/screen_viewer*.rs")
        self.assertTrue(matcher.match("src/screen_viewer.rs"))
        self.assertTrue(matcher.match("src/screen_viewer_host.rs"))
        self.assertFalse(matcher.match("src/screen_viewer/active.rs"))

    def test_question_mark_matches_one_character(self) -> None:
        matcher = check_lint_scopes.glob_to_regex("src/a?.rs")
        self.assertTrue(matcher.match("src/ab.rs"))
        self.assertFalse(matcher.match("src/abc.rs"))


class RuleGlobsTest(unittest.TestCase):
    def test_quoted_and_unquoted_lists(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            path = pathlib.Path(scratch) / "rule.yml"
            path.write_text(
                "id: demo\n"
                "files:\n"
                '  - "src/**/*.rs"\n'
                "  - tests/**/*.rs\n"
                "rule:\n"
                "  pattern: fn demo() {}\n",
                encoding="utf-8",
            )
            self.assertEqual(
                check_lint_scopes.rule_globs(path), ["src/**/*.rs", "tests/**/*.rs"]
            )

    def test_missing_files_block_is_empty(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            path = pathlib.Path(scratch) / "rule.yml"
            path.write_text("id: demo\nrule:\n  pattern: fn demo() {}\n", encoding="utf-8")
            self.assertEqual(check_lint_scopes.rule_globs(path), [])


class LintTest(unittest.TestCase):
    def test_clean_rule_tree_passes(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch))
            self.assertEqual(check_lint_scopes.lint(root), [])

    def test_dead_glob_fails(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch), globs=("src/nope/**/*.rs",))
            failures = check_lint_scopes.lint(root)
            self.assertTrue(any("matches no file" in f for f in failures), failures)

    def test_missing_fixture_fails(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch), fixture=None)
            failures = check_lint_scopes.lint(root)
            self.assertTrue(any("no planted cases" in f for f in failures), failures)

    def test_orphan_fixture_fails(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch), fixture="ghost-rule")
            failures = check_lint_scopes.lint(root)
            self.assertTrue(any("fixture has no matching rule" in f for f in failures), failures)

    def test_rule_without_files_fails(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch), globs=())
            failures = check_lint_scopes.lint(root)
            self.assertTrue(any("has no `files:` globs" in f for f in failures), failures)

    def test_duplicate_rule_id_fails(self) -> None:
        with tempfile.TemporaryDirectory() as scratch:
            root = plant(pathlib.Path(scratch))
            (root / "lint" / "ast-grep" / "copy.yml").write_text(
                "id: planted-rule\nfiles:\n  - \"src/**/*.rs\"\nrule:\n  pattern: fn x() {}\n",
                encoding="utf-8",
            )
            failures = check_lint_scopes.lint(root)
            self.assertTrue(any("duplicate rule id" in f for f in failures), failures)

    def test_repository_rules_pass(self) -> None:
        self.assertEqual(check_lint_scopes.lint(REPO_ROOT), [])


class SelfTestTest(unittest.TestCase):
    def test_self_test_exits_zero(self) -> None:
        self.assertEqual(check_lint_scopes.self_test(), 0)


if __name__ == "__main__":
    unittest.main()

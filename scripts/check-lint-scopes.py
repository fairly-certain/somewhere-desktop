#!/usr/bin/env python3
"""Keep the ast-grep rule set honest.

Every rule in `lint/ast-grep/*.yml` must be able to fire: its `files:` globs must match at least
one file in the tree, and it must have a planted-case fixture at `lint/ast-grep-tests/<id>-test.yml`.
A stale glob or a rule with no fixture silently never runs, which is how structural guards rot.

`--self-test` plants temporary rule trees and proves a dead glob, a missing fixture and an orphan
fixture are each rejected.
"""

from __future__ import annotations

import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RULE_DIR = Path("lint/ast-grep")
TEST_DIR = Path("lint/ast-grep-tests")


def glob_to_regex(pattern: str) -> re.Pattern[str]:
    """Translate a gitignore-style glob into a regex anchored at both ends."""
    out = []
    index = 0
    while index < len(pattern):
        if pattern.startswith("**/", index):
            out.append("(?:[^/]+/)*")
            index += 3
        elif pattern.startswith("**", index):
            out.append(".*")
            index += 2
        elif pattern[index] == "*":
            out.append("[^/]*")
            index += 1
        elif pattern[index] == "?":
            out.append("[^/]")
            index += 1
        else:
            out.append(re.escape(pattern[index]))
            index += 1
    return re.compile("".join(out) + r"\Z")


def tracked_files(root: Path) -> list[str]:
    """Files the rule scan actually visits: tracked plus untracked-not-ignored."""
    if (root / ".git").exists():
        proc = subprocess.run(
            [
                "git",
                "-C",
                str(root),
                "-c",
                "core.fsmonitor=false",
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
            ],
            capture_output=True,
            check=False,
        )
        if proc.returncode != 0:
            raise SystemExit(
                "error: git ls-files failed: " + proc.stderr.decode("utf-8", "replace").strip()
            )
        return [p for p in proc.stdout.decode("utf-8").split("\0") if p]
    return sorted(
        str(path.relative_to(root))
        for path in root.rglob("*")
        if path.is_file() and ".git" not in path.parts
    )


def rule_files(root: Path) -> list[Path]:
    return sorted((root / RULE_DIR).glob("*.yml"))


def fixture_files(root: Path) -> list[Path]:
    return sorted((root / TEST_DIR).glob("*-test.yml"))


def rule_id(path: Path) -> str:
    for line in path.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^id:\s*(\S+)\s*$", line)
        if match:
            return match.group(1)
    return path.stem


def rule_globs(path: Path) -> list[str]:
    """The `files:` list of one rule, read without a YAML dependency."""
    globs: list[str] = []
    in_files = False
    for line in path.read_text(encoding="utf-8").splitlines():
        if re.match(r"^files:\s*$", line):
            in_files = True
            continue
        if in_files:
            match = re.match(r"^\s+-\s*[\"']?([^\"'#]+?)[\"']?\s*$", line)
            if match:
                globs.append(match.group(1))
                continue
            if line.strip() and not line.startswith((" ", "\t")):
                break
            if not line.strip():
                continue
            break
    return globs


def lint(root: Path) -> list[str]:
    failures: list[str] = []
    files = tracked_files(root)
    rules = rule_files(root)
    fixtures = {fixture.name.removesuffix("-test.yml") for fixture in fixture_files(root)}

    if not rules:
        failures.append(f"no ast-grep rules found under {RULE_DIR}")

    seen_ids: dict[str, Path] = {}
    for rule in rules:
        identifier = rule_id(rule)
        if identifier in seen_ids:
            failures.append(f"{rule.name}: duplicate rule id {identifier!r} (also {seen_ids[identifier].name})")
        seen_ids[identifier] = rule

        globs = rule_globs(rule)
        if not globs:
            failures.append(f"{rule.name}: has no `files:` globs, so it never runs")
        for glob in globs:
            matcher = glob_to_regex(glob)
            if not any(matcher.match(path) for path in files):
                failures.append(f"{rule.name}: `files:` glob {glob!r} matches no file in the tree")

        if identifier not in fixtures:
            failures.append(
                f"{rule.name}: no planted cases at {TEST_DIR / (identifier + '-test.yml')}"
            )

    for fixture in sorted(fixtures - set(seen_ids)):
        failures.append(f"{TEST_DIR / (fixture + '-test.yml')}: fixture has no matching rule")

    return failures


def main(argv: list[str]) -> int:
    if argv:
        print("usage: check-lint-scopes.py", file=sys.stderr)
        return 2
    failures = lint(ROOT)
    if failures:
        for failure in failures:
            print(failure, file=sys.stderr)
        return 1
    print(
        f"check-lint-scopes: OK ({len(rule_files(ROOT))} rules, every files: glob matches, "
        "every rule has planted cases)"
    )
    return 0


def _plant(root: Path, rule: str, glob: str, *, fixture: str | None) -> None:
    (root / RULE_DIR).mkdir(parents=True, exist_ok=True)
    (root / TEST_DIR).mkdir(parents=True, exist_ok=True)
    (root / "src").mkdir(parents=True, exist_ok=True)
    (root / "src" / "main.rs").write_text("fn main() {}\n", encoding="utf-8")
    (root / RULE_DIR / f"{rule}.yml").write_text(
        f"id: {rule}\n"
        "language: rust\n"
        "severity: error\n"
        'message: "planted"\n'
        "files:\n"
        f"  - {glob}\n"
        "rule:\n"
        "  pattern: fn main() {}\n",
        encoding="utf-8",
    )
    if fixture is not None:
        (root / TEST_DIR / f"{fixture}-test.yml").write_text(
            f"id: {fixture}\nvalid:\n  - |\n    fn other() {{}}\n",
            encoding="utf-8",
        )


def self_test() -> int:
    cases: list[tuple[str, str, str, str | None, bool]] = [
        ("live glob with fixture", "planted-live", "src/**/*.rs", "planted-live", True),
        ("dead glob", "planted-dead", "src/nonexistent/**/*.rs", "planted-dead", False),
        ("missing fixture", "planted-no-fixture", "src/**/*.rs", None, False),
        ("orphan fixture", "planted-orphan", "src/**/*.rs", "other-rule", False),
    ]
    failures = 0
    with tempfile.TemporaryDirectory(prefix="check-lint-scopes-") as scratch:
        for index, (label, rule, glob, fixture, should_pass) in enumerate(cases):
            root = Path(scratch) / f"case{index}"
            _plant(root, rule, glob, fixture=fixture)
            found = lint(root)
            if bool(found) == should_pass:
                failures += 1
                print(
                    f"check-lint-scopes self-test: {label} -> expected "
                    f"{'pass' if should_pass else 'failure'}, got {found or 'pass'}",
                    file=sys.stderr,
                )
    if failures:
        return 1
    print(f"check-lint-scopes self-test: OK ({len(cases)} planted rule trees)")
    return 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(self_test())
    sys.exit(main(sys.argv[1:]))

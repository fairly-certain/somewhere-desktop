#!/usr/bin/env python3
"""Assert CI runs every `scripts/check-*.py` guard that `make check` runs.

`make check` is the local contract and `.github/workflows/check.yml` is the CI one. When a guard
is added to the Makefile only, CI stays green while the invariant rots. This parses both files:
the `check:` prerequisites, each prerequisite target's recipe, and every `make <target>` /
literal `scripts/check-*.py` mention in the workflow, then reports the difference.

Comments are stripped before scanning, and an invocation carrying `--self-test` never counts as
a real repository check. Otherwise a commented-out call or a self-test-only target would make a
deleted guard look present.

`--self-test` plants Makefile/workflow pairs and proves a commented-out guard, a self-test-only
guard and a guard missing from CI are each rejected.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAKEFILE = "Makefile"
WORKFLOW = Path(".github/workflows/check.yml")
SCRIPT_RE = re.compile(r"scripts/(check-[A-Za-z0-9_-]+\.py)")
TARGET_RE = re.compile(r"^([A-Za-z0-9_][A-Za-z0-9_.-]*)\s*:(?!=)")
MAKE_CALL_RE = re.compile(r"(?:^|[\s;&|(])make\s+((?:[A-Za-z0-9_.-]+\s*)+)")
SELF_TEST_FLAG = "--self-test"
# Longest-first so `make check-fast` is never read as `make check`.
CONTINUATION = "\\"
SEPARATORS_RE = re.compile(r"[;|&]")


def strip_inline_comment(line: str) -> str:
    """Drop a `# ...` comment that starts a token, leaving quoted `#` characters alone."""
    in_single = False
    in_double = False
    index = 0
    while index < len(line):
        char = line[index]
        if in_single:
            if char == "'":
                in_single = False
        elif in_double:
            if char == "\\":
                index += 1
            elif char == '"':
                in_double = False
        elif char == "'":
            in_single = True
        elif char == '"':
            in_double = True
        elif char == "#" and (index == 0 or line[index - 1] in " \t"):
            return line[:index]
        index += 1
    return line


def strip_comments(text: str) -> str:
    return "\n".join(strip_inline_comment(line) for line in text.splitlines())


def invocations(line: str) -> set[str]:
    """Scripts run as real repository checks on this line (no `--self-test` command)."""
    found: set[str] = set()
    for match in SCRIPT_RE.finditer(line):
        command = SEPARATORS_RE.split(line[match.end() :], maxsplit=1)[0]
        if SELF_TEST_FLAG in command:
            continue
        found.add(f"scripts/{match.group(1)}")
    return found


def parse_makefile(text: str) -> tuple[dict[str, list[str]], list[str]]:
    """Return `(target -> recipe lines, check prerequisites)`."""
    clean = strip_comments(text)
    targets: dict[str, list[str]] = {}
    current: str | None = None
    for line in clean.splitlines():
        if line.startswith("\t"):
            if current is not None:
                targets[current].append(line)
            continue
        match = TARGET_RE.match(line)
        if match:
            current = match.group(1)
            targets.setdefault(current, [])
            continue
        if line and not line[0].isspace():
            current = None
    check_line = next(
        (line for line in clean.splitlines() if re.match(r"^check\s*:", line)), ""
    )
    prereqs = check_line.split(":", 1)[1].split() if check_line else []
    return targets, prereqs


def scripts_by_target(targets: dict[str, list[str]]) -> dict[str, set[str]]:
    return {
        target: {script for line in lines for script in invocations(line)}
        for target, lines in targets.items()
    }


def make_check_scripts(targets: dict[str, list[str]], prereqs: list[str]) -> dict[str, str]:
    """Map each script `make check` runs to the target that runs it."""
    per_target = scripts_by_target(targets)
    found: dict[str, str] = {}
    for prereq in prereqs:
        for script in sorted(per_target.get(prereq, set())):
            found.setdefault(script, prereq)
    return found


def ci_scripts(workflow_text: str, per_target: dict[str, set[str]]) -> set[str]:
    """Every guard script the workflow runs, expanding `make <target>` invocations."""
    clean = strip_comments(workflow_text)
    found: set[str] = set()
    for line in clean.splitlines():
        found |= invocations(line)
        for match in MAKE_CALL_RE.finditer(line):
            for target in match.group(1).split():
                found |= per_target.get(target, set())
    return found


def lint(makefile_text: str, workflow_text: str) -> list[str]:
    targets, prereqs = parse_makefile(makefile_text)
    if not prereqs:
        return ["Makefile has no `check:` prerequisites to compare"]
    per_target = scripts_by_target(targets)
    local = make_check_scripts(targets, prereqs)
    if not local:
        return ["`make check` runs no scripts/check-*.py guard, so parity proves nothing"]
    remote = ci_scripts(workflow_text, per_target)
    return [
        f"{script}: run by `make check` (target `{target}`) but never by {WORKFLOW}"
        for script, target in sorted(local.items())
        if script not in remote
    ]


def main(argv: list[str]) -> int:
    if argv:
        print("usage: check-guard-parity.py", file=sys.stderr)
        return 2
    makefile = (ROOT / MAKEFILE).read_text(encoding="utf-8")
    workflow = (ROOT / WORKFLOW).read_text(encoding="utf-8")
    failures = lint(makefile, workflow)
    if failures:
        for failure in failures:
            print(failure, file=sys.stderr)
        return 1
    targets, prereqs = parse_makefile(makefile)
    local = make_check_scripts(targets, prereqs)
    print(f"check-guard-parity: OK ({len(local)} guards run by both `make check` and {WORKFLOW})")
    return 0


def self_test() -> int:
    makefile_ok = (
        "check: guards other\n"
        "\n"
        "guards:\n"
        "\tpython3 scripts/check-alpha.py\n"
        "\n"
        "other:\n"
        "\tpython3 scripts/check-beta.py\n"
    )
    workflow_ok = (
        "      - run: python3 scripts/check-alpha.py\n"
        "      - run: make other\n"
    )
    cases: list[tuple[str, str, str, bool]] = [
        ("literal CI step", makefile_ok, workflow_ok, True),
        (
            "guard missing from CI",
            makefile_ok,
            "      - run: python3 scripts/check-alpha.py\n",
            False,
        ),
        (
            "make-expanded CI step",
            makefile_ok,
            "      - run: make guards other\n",
            True,
        ),
        (
            "commented-out CI step",
            makefile_ok,
            "      # - run: python3 scripts/check-alpha.py\n"
            "      - run: make other\n",
            False,
        ),
        (
            "self-test-only CI step",
            makefile_ok,
            "      - run: python3 scripts/check-alpha.py --self-test\n"
            "      - run: make other\n",
            False,
        ),
        (
            "commented-out make invocation",
            makefile_ok,
            "      # - run: make guards\n      - run: make other\n",
            False,
        ),
        (
            "single real invocation deleted",
            makefile_ok,
            "      - run: make other\n",
            False,
        ),
        (
            "self-test-only Makefile target",
            "check: guards\n\nguards:\n\tpython3 scripts/check-alpha.py --self-test\n",
            "      - run: make guards\n",
            False,
        ),
        (
            "commented-out Makefile invocation",
            "check: guards\n\nguards:\n\t# python3 scripts/check-alpha.py\n",
            "      - run: make guards\n",
            False,
        ),
        (
            "no guards at all",
            "check: fmt\n\nfmt:\n\tcargo fmt --all\n",
            "      - run: cargo fmt --all -- --check\n",
            False,
        ),
    ]
    failures = 0
    for label, makefile, workflow, should_pass in cases:
        found = lint(makefile, workflow)
        if bool(found) == should_pass:
            failures += 1
            print(
                f"check-guard-parity self-test: {label} -> expected "
                f"{'pass' if should_pass else 'failure'}, got {found or 'pass'}",
                file=sys.stderr,
            )
    if failures:
        return 1
    print(f"check-guard-parity self-test: OK ({len(cases)} planted guard pairs)")
    return 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(self_test())
    sys.exit(main(sys.argv[1:]))

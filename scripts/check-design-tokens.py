#!/usr/bin/env python3
"""Static design-token and file-shape guard for clients/desktop/src/.

Inspired by anomalyco/hex's scripts/code-shape.py and Forge's boundary.toml:
- Raw colour constructors (Color::rgb*, Color::hex, Color::from_*) belong only
  in src/theme.rs.
- Non-test Rust source files stay under 600 lines.
"""

from __future__ import annotations

import pathlib
import re
import sys

MAX_NON_TEST_LINES = 600
COLOR_LITERAL_RE = re.compile(r"\bColor::(?:rgba|rgb|hex|from_rgba|from_rgb|srgba)\b")
CFG_TEST_RE = re.compile(r"^\s*#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]")


def non_test_lines(path: pathlib.Path) -> list[tuple[int, str]]:
    lines: list[tuple[int, str]] = []
    for idx, line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        if CFG_TEST_RE.match(line):
            break
        lines.append((idx, line))
    return lines


def main() -> int:
    root = pathlib.Path(__file__).resolve().parent.parent
    src_dir = root / "src"
    failures: list[str] = []

    for path in sorted(src_dir.rglob("*.rs")):
        rel = path.relative_to(root).as_posix()
        lines = non_test_lines(path)
        code_lines = [
            line for _, line in lines if line.strip() and not line.strip().startswith("//")
        ]
        if len(code_lines) > MAX_NON_TEST_LINES:
            failures.append(
                f"{rel}: {len(code_lines)} non-test lines exceeds limit {MAX_NON_TEST_LINES}"
            )
        if rel != "src/theme.rs":
            for lineno, line in lines:
                if COLOR_LITERAL_RE.search(line):
                    failures.append(
                        f"{rel}:{lineno}: raw Color literal outside src/theme.rs: {line.strip()}"
                    )

    if failures:
        for item in failures:
            print(f"check-design-tokens: {item}", file=sys.stderr)
        return 1

    print("check-design-tokens: ok")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

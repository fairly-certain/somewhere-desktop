#!/usr/bin/env python3
"""Verify that every anomalyco/rune git dependency and [patch.crates-io] entry
in clients/desktop/Cargo.toml uses the exact same URL and commit revision."""

from __future__ import annotations

import pathlib
import re
import sys

REQUIRED_PATCHES = (
    "wgpu-hal",
    "naga",
    "winit",
    "sctk-adwaita",
    "parley_engine",
    "accesskit_windows",
    "accesskit_atspi_common",
    "accesskit_macos",
)

LINE_RE = re.compile(
    r'^(?P<crate>[A-Za-z0-9_-]+)\s*=\s*\{[^}]*git\s*=\s*"(?P<url>[^"]+)"[^}]*rev\s*=\s*"(?P<rev>[0-9a-f]{40})"[^}]*\}'
)


def main() -> int:
    manifest = pathlib.Path(__file__).resolve().parent.parent / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")

    rune_entries: list[tuple[str, str, str]] = []
    for raw_line in text.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        match = LINE_RE.match(line)
        if not match:
            continue
        url = match.group("url")
        if "anomalyco/rune" not in url:
            continue
        rune_entries.append((match.group("crate"), url, match.group("rev")))

    if not rune_entries:
        print("check-rune-pins: no anomalyco/rune git pins found", file=sys.stderr)
        return 1

    urls = {url for _, url, _ in rune_entries}
    revs = {rev for _, _, rev in rune_entries}
    if len(urls) != 1:
        print(f"check-rune-pins: mismatched Rune git URLs: {sorted(urls)}", file=sys.stderr)
        return 1
    if len(revs) != 1:
        print(f"check-rune-pins: mismatched Rune revisions: {sorted(revs)}", file=sys.stderr)
        return 1

    present = {crate for crate, _, _ in rune_entries}
    missing = [crate for crate in REQUIRED_PATCHES if crate not in present]
    if missing:
        print(
            f"check-rune-pins: missing required Rune [patch.crates-io] entries: {', '.join(missing)}",
            file=sys.stderr,
        )
        return 1

    rev = next(iter(revs))
    print(f"check-rune-pins: ok ({len(rune_entries)} entries pinned to {rev[:12]})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

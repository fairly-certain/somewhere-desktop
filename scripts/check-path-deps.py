#!/usr/bin/env python3
"""Reject Cargo path dependencies that resolve outside this checkout."""

import sys
import tomllib
from pathlib import Path


def paths(table):
    for name, value in table.items():
        if name == "path" and isinstance(value, str):
            yield ("path", value)
        if name == "git" and isinstance(value, str) and value.startswith("file://"):
            yield ("git", value)
        if isinstance(value, dict):
            yield from paths(value)


root = Path(__file__).resolve().parents[1]
failures = []
for manifest in root.rglob("Cargo.toml"):
    if manifest.relative_to(root).parts[0] in {".git", "target"}:
        continue
    with manifest.open("rb") as file:
        for kind, value in paths(tomllib.load(file)):
            if kind == "git":
                failures.append(f"{manifest.relative_to(root)}: {value} uses local file:// git source")
            elif not (manifest.parent / value).resolve().is_relative_to(root):
                failures.append(f"{manifest.relative_to(root)}: {value} leaves the checkout")
if failures:
    sys.exit("\n".join(failures))
